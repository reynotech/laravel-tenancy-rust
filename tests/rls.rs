//! Single-database tenancy with PostgreSQL row-level security. These tests need the PostgreSQL
//! backend (`TENANCY_TEST_DB=postgres`) and skip themselves on the others.

mod common;

use laravel::db::{self, sqlx::AssertSqlSafe};
use laravel::testing::prelude::*;
use tenancy::{CENTRAL_CONNECTION, Rls, Tenancy, TenancyConfig, Tenants};

fn create() -> Application {
    common::with_rls().create()
}

/// The migrated database, with the role and the policies in place.
async fn ready(app: &Application) {
    common::prepare(app).await;
    Rls::sync().await.unwrap();
}

/// A statement as the owner of the tables, whatever scope it is called in.
async fn admin(sql: &str) {
    db::connection(CENTRAL_CONNECTION)
        .unwrap()
        .query(AssertSqlSafe(sql.to_owned()))
        .unprepared()
        .await
        .unwrap();
}

/// Rows of a table as the owner sees them: all of them.
async fn all_rows(table: &str) -> u64 {
    db::table(table)
        .connection(CENTRAL_CONNECTION)
        .count()
        .await
        .unwrap()
}

/// Rows of a table as the current tenant sees them.
async fn visible(table: &str) -> u64 {
    db::table(table).count().await.unwrap()
}

async fn add_project(name: &str) {
    db::query!("INSERT INTO projects (name) VALUES ({name})")
        .statement()
        .await
        .unwrap();
}

async fn project_id(name: &str) -> i64 {
    db::query!("SELECT id FROM projects WHERE name = {name}")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap()
}

#[laravel::test(app = create)]
async fn the_plan_lists_tenant_tables_by_distance_from_the_tenant_column(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;

    let plan = Rls::plan().await.unwrap();
    let shape: Vec<(&str, usize)> = plan.iter().map(|t| (t.name.as_str(), t.depth)).collect();

    assert_eq!(
        shape,
        [("projects", 0), ("tasks", 1), ("comments", 2)],
        "`plain_notes` has no path to a tenant, and the package's own tables are never exposed"
    );
}

#[laravel::test(app = create)]
async fn the_role_is_not_a_superuser_and_cannot_bypass_the_policies(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let role = laravel::config::config()
        .section::<TenancyConfig>()
        .rls
        .clone()
        .unwrap()
        .role;

    let row = db::connection(CENTRAL_CONNECTION)
        .unwrap()
        .query(AssertSqlSafe(format!(
            "SELECT rolsuper, rolbypassrls, rolcreatedb, rolcreaterole, rolcanlogin FROM pg_roles WHERE rolname = '{role}'"
        )))
        .select()
        .await
        .unwrap()
        .remove(0);

    assert!(!row.try_get::<bool>("rolsuper").unwrap());
    assert!(!row.try_get::<bool>("rolbypassrls").unwrap());
    assert!(!row.try_get::<bool>("rolcreatedb").unwrap());
    assert!(!row.try_get::<bool>("rolcreaterole").unwrap());
    assert!(row.try_get::<bool>("rolcanlogin").unwrap());
}

#[laravel::test(app = create)]
async fn tenants_see_only_their_own_rows(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        add_project("a1").await;
        add_project("a2").await;
    })
    .await
    .unwrap();
    Tenancy::run(&beta, async { add_project("b1").await })
        .await
        .unwrap();

    assert_eq!(Tenancy::run(&acme, visible("projects")).await.unwrap(), 2);
    assert_eq!(Tenancy::run(&beta, visible("projects")).await.unwrap(), 1);
    assert_eq!(all_rows("projects").await, 3, "the owner sees every row");
    // The default put each row under the tenant that inserted it.
    let owner: Vec<String> = db::table("projects")
        .connection(CENTRAL_CONNECTION)
        .order_by("name")
        .pluck("tenant_id")
        .await
        .unwrap();
    assert_eq!(owner, ["acme", "acme", "beta"]);
}

#[laravel::test(app = create)]
async fn tables_without_the_tenant_column_follow_their_foreign_keys(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        add_project("p").await;
        let project = project_id("p").await;
        db::query!("INSERT INTO tasks (project_id, title) VALUES ({project}, 't')")
            .statement()
            .await
            .unwrap();
        let task: i64 = db::query!("SELECT id FROM tasks")
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap();
        db::query!("INSERT INTO comments (task_id, body) VALUES ({task}, 'c')")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();

    assert_eq!(Tenancy::run(&acme, visible("tasks")).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&acme, visible("comments")).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&beta, visible("tasks")).await.unwrap(), 0);
    assert_eq!(Tenancy::run(&beta, visible("comments")).await.unwrap(), 0);

    // Another tenant cannot hang a task on a project it cannot see.
    let project = db::table("projects")
        .connection(CENTRAL_CONNECTION)
        .value::<i64>("id")
        .await
        .unwrap()
        .unwrap();
    let sneaky = Tenancy::run(&beta, async {
        db::query!("INSERT INTO tasks (project_id, title) VALUES ({project}, 'sneaky')")
            .statement()
            .await
    })
    .await
    .unwrap();
    assert!(
        sneaky.is_err(),
        "the policy refuses a row of another tenant's project"
    );
    assert_eq!(all_rows("tasks").await, 1);
}

#[laravel::test(app = create)]
async fn a_tenant_cannot_write_or_change_the_rows_of_another(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenancy::run(&beta, async { add_project("beta-project").await })
        .await
        .unwrap();

    Tenancy::run(&acme, async {
        // Naming another tenant on insert is refused.
        let forged = db::query!("INSERT INTO projects (tenant_id, name) VALUES ('beta', 'forged')")
            .statement()
            .await;
        assert!(forged.is_err());
        // Updating or deleting what it cannot see touches nothing.
        let updated = db::query!("UPDATE projects SET name = 'taken' WHERE name = 'beta-project'")
            .statement()
            .await
            .unwrap();
        assert_eq!(updated.rows_affected(), 0);
        let deleted = db::query!("DELETE FROM projects WHERE name = 'beta-project'")
            .statement()
            .await
            .unwrap();
        assert_eq!(deleted.rows_affected(), 0);
        // Moving its own row to another tenant is refused as well.
        add_project("mine").await;
        let moved = db::query!("UPDATE projects SET tenant_id = 'beta' WHERE name = 'mine'")
            .statement()
            .await;
        assert!(moved.is_err());
    })
    .await
    .unwrap();

    let names: Vec<String> = db::table("projects")
        .connection(CENTRAL_CONNECTION)
        .order_by("name")
        .pluck("name")
        .await
        .unwrap();
    assert_eq!(names, ["beta-project", "mine"]);
}

#[laravel::test(app = create)]
async fn the_role_has_no_access_to_central_or_unrelated_tables(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();

    Tenancy::run(&acme, async {
        for table in [
            "tenants",
            "domains",
            "plain_notes",
            "migrations",
            "tenant_impersonation_tokens",
        ] {
            let result = db::table(table).count().await;
            assert!(
                result.is_err(),
                "`{table}` must be out of reach: {result:?}"
            );
        }
        // Nor can it create tables of its own.
        let created = db::query!("CREATE TABLE sneaky (id int)").statement().await;
        assert!(created.is_err());
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn creating_a_tenant_makes_no_database_and_runs_no_migrations(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;

    Tenants::create("acme", &["acme.test"]).await.unwrap();

    assert!(
        !common::database_exists("acme").await,
        "tenants share the database"
    );
    assert_eq!(Tenants::all().await.unwrap().len(), 1);
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    assert_eq!(Tenants::migrate(&config, "acme", |_| {}).await.unwrap(), 0);
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_removes_its_rows_children_first_and_nobody_elses(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    for tenant in [&acme, &beta] {
        Tenancy::run(tenant, async {
            add_project("p").await;
            let project = project_id("p").await;
            db::query!("INSERT INTO tasks (project_id, title) VALUES ({project}, 't')")
                .statement()
                .await
                .unwrap();
            let task: i64 = db::query!("SELECT id FROM tasks")
                .scalar::<i64>()
                .await
                .unwrap()
                .unwrap();
            db::query!("INSERT INTO comments (task_id, body) VALUES ({task}, 'c')")
                .statement()
                .await
                .unwrap();
        })
        .await
        .unwrap();
    }
    assert_eq!(all_rows("comments").await, 2);

    Tenants::delete("acme").await.unwrap();

    for table in ["projects", "tasks", "comments"] {
        assert_eq!(all_rows(table).await, 1, "{table}: only beta's row is left");
    }
    assert!(Tenants::find("acme").await.unwrap().is_none());
    assert_eq!(Tenancy::run(&beta, visible("comments")).await.unwrap(), 1);
}

#[laravel::test(app = create)]
async fn a_connection_that_never_named_a_tenant_fails_closed(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async { add_project("a").await })
        .await
        .unwrap();

    let url = laravel::config::config()
        .section::<TenancyConfig>()
        .rls
        .clone()
        .unwrap()
        .connection_url();
    db::manager().add_connection(
        "rls_without_tenant",
        laravel::config::database::ConnectionConfig::new(url).max_connections(1),
    );
    let result = db::using_connection("rls_without_tenant", async {
        db::table("projects").count().await
    })
    .await;

    assert!(
        result.is_err(),
        "no tenant means no rows, not all rows: {result:?}"
    );
}

#[laravel::test(app = create)]
async fn sync_can_run_again_and_covers_tables_added_later(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    Rls::sync().await.unwrap();
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    assert!(
        Rls::plan()
            .await
            .unwrap()
            .iter()
            .all(|t| t.name != "attachments"),
        "not there yet"
    );

    admin("CREATE TABLE attachments (id bigserial PRIMARY KEY, comment_id bigint NOT NULL REFERENCES comments(id), name text)").await;
    Rls::sync().await.unwrap();

    let attachments = Rls::plan()
        .await
        .unwrap()
        .into_iter()
        .find(|table| table.name == "attachments")
        .expect("planned after the sync");
    assert_eq!(attachments.depth, 3);
    Tenancy::run(&acme, async {
        add_project("p").await;
        let project = project_id("p").await;
        db::query!("INSERT INTO tasks (project_id, title) VALUES ({project}, 't')")
            .statement()
            .await
            .unwrap();
        let task: i64 = db::query!("SELECT id FROM tasks")
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap();
        db::query!("INSERT INTO comments (task_id, body) VALUES ({task}, 'c')")
            .statement()
            .await
            .unwrap();
        let comment: i64 = db::query!("SELECT id FROM comments")
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap();
        // The sequence was granted too: the insert needs `nextval`.
        db::query!("INSERT INTO attachments (comment_id, name) VALUES ({comment}, 'f.txt')")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();
    assert_eq!(
        Tenancy::run(&acme, visible("attachments")).await.unwrap(),
        1
    );
    assert_eq!(
        Tenancy::run(&beta, visible("attachments")).await.unwrap(),
        0
    );
}

#[laravel::test(app = create)]
async fn tenants_working_at_the_same_time_never_mix_rows(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    let mut workers = Vec::new();
    for tenant in ["acme", "beta"] {
        workers.push(laravel::task::spawn(async move {
            Tenancy::run_for(tenant, async {
                for i in 0..30 {
                    add_project(&format!("{tenant}-{i}")).await;
                    // Reading in between keeps the pool's connections changing hands.
                    let names: Vec<String> = db::table("projects").pluck("name").await.unwrap();
                    assert!(
                        names.iter().all(|name| name.starts_with(tenant)),
                        "{tenant} saw {names:?}"
                    );
                }
            })
            .await
            .unwrap();
        }));
    }
    for worker in workers {
        worker.await.unwrap();
    }

    assert_eq!(all_rows("projects").await, 60);
    for tenant in ["acme", "beta"] {
        assert_eq!(
            Tenancy::run_for(tenant, visible("projects")).await.unwrap(),
            30
        );
    }
}

#[laravel::test(app = create)]
async fn the_commands_show_and_apply_the_policies(app: Application) {
    if !common::rls_available() {
        return;
    }
    common::prepare(&app).await;

    let role = laravel::config::config()
        .section::<TenancyConfig>()
        .rls
        .clone()
        .unwrap()
        .role;
    let roles = || async {
        db::connection(CENTRAL_CONNECTION)
            .unwrap()
            .query(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM pg_roles WHERE rolname = '{role}'"
            )))
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap()
    };

    app.command("tenants:rls --pretend")
        .await
        .assert_successful()
        .assert_output_contains("projects (has the tenant column)")
        .assert_output_contains("comments (through task_id -> tasks, 2 step(s))");
    assert_eq!(roles().await, 0, "--pretend changes nothing");
    app.command("tenants:rls")
        .await
        .assert_successful()
        .assert_error_output_contains("policies are in place");
    assert_eq!(roles().await, 1);

    // With the policies in, a tenant created afterwards is isolated.
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async { add_project("a").await })
        .await
        .unwrap();
    assert_eq!(Tenancy::run(&acme, visible("projects")).await.unwrap(), 1);

    app.command("tenants:migrate")
        .await
        .assert_successful()
        .assert_error_output_contains("run `migrate` once");
    app.command("tenants:migrate-fresh --force")
        .await
        .assert_failed()
        .assert_error_output_contains("no database to rebuild");
}

#[laravel::test(app = create)]
async fn rebuilding_one_tenants_database_is_refused(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let error = Tenants::recreate("acme").await.unwrap_err();
    assert!(error.to_string().contains("row-level security"), "{error}");
}

// ---- configuration

fn plain() -> Application {
    common::with_notes().create()
}

#[laravel::test(app = plain)]
async fn without_rls_the_command_says_so(app: Application) {
    common::prepare(&app).await;
    app.command("tenants:rls")
        .await
        .assert_failed()
        .assert_error_output_contains("not configured");
}

fn with_a_mysql_url() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().rls = Some(tenancy::RlsConfig {
                url: "mysql://{user}:{password}@h/d".into(),
                password: "x".into(),
                ..tenancy::RlsConfig::default()
            });
        })
        .create()
}

#[laravel::test(app = with_a_mysql_url)]
#[should_panic(expected = "must be a PostgreSQL URL")]
async fn rls_on_another_database_stops_the_application_from_booting(_app: Application) {}

fn with_rls_and_schemas() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.schema_per_tenant = true;
            tenancy.rls = Some(tenancy::RlsConfig {
                url: "postgres://{user}:{password}@h/d".into(),
                password: "x".into(),
                ..tenancy::RlsConfig::default()
            });
        })
        .create()
}

#[laravel::test(app = with_rls_and_schemas)]
#[should_panic(expected = "schema_per_tenant")]
async fn rls_cannot_be_combined_with_schemas(_app: Application) {}

// ---- work that lost its tenant connection must not read every tenant's rows

/// What the jobs below saw: `scoped:<n>` or `lost:<error>`.
static JOB_OUTCOMES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn outcomes() -> Vec<String> {
    JOB_OUTCOMES.lock().unwrap().clone()
}

/// A job that counts the projects it can see, and forgot `tenant_scoped`.
#[derive(laravel::queue::Queueable, serde::Serialize, serde::Deserialize)]
struct CountForgetful {
    label: String,
}

#[laravel::queue::job]
impl CountForgetful {
    async fn handle(self) -> laravel::Result<()> {
        let outcome = match db::table("projects").count().await {
            Ok(n) => format!("{}:saw {n}", self.label),
            Err(error) => format!("{}:refused {error}", self.label),
        };
        JOB_OUTCOMES.lock().unwrap().push(outcome);
        Ok(())
    }
}

/// The same job, done right.
#[derive(laravel::queue::Queueable, serde::Serialize, serde::Deserialize)]
struct CountScoped {
    label: String,
}

#[laravel::queue::job]
impl CountScoped {
    fn middleware(&self) -> impl laravel::queue::IntoMiddleware {
        tenancy::tenant_scoped
    }

    async fn handle(self) -> laravel::Result<()> {
        let n = db::table("projects").count().await?;
        JOB_OUTCOMES
            .lock()
            .unwrap()
            .push(format!("{}:saw {n}", self.label));
        Ok(())
    }
}

fn with_queue() -> Application {
    common::with_rls_and_queue().create()
}

fn without_the_guard() -> Application {
    common::with_rls()
        .with_config(|config, _| {
            if let Some(rls) = config.section_mut::<TenancyConfig>().rls.as_mut() {
                rls.guard_central = false;
            }
        })
        .create()
}

async fn two_tenants_with_a_project_each() -> (tenancy::Tenant, tenancy::Tenant) {
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    for tenant in [&acme, &beta] {
        Tenancy::run(tenant, async { add_project("p").await })
            .await
            .unwrap();
    }
    (acme, beta)
}

#[laravel::test(app = create)]
async fn a_query_on_a_tenant_table_with_the_central_connection_in_a_tenant_scope_is_refused(
    app: Application,
) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    two_tenants_with_a_project_each().await;

    // The context names the tenant, the connection is the central one: what a job without
    // `tenant_scoped` looks like.
    laravel::context::add(Tenancy::CONTEXT_KEY, "acme".to_owned());
    let mut refused = Vec::new();
    for table in ["projects", "tasks", "comments"] {
        match db::table(table).count().await {
            Ok(n) => panic!("`{table}` answered with {n} rows"),
            Err(error) => refused.push(error),
        }
    }
    laravel::context::forget(Tenancy::CONTEXT_KEY);

    for error in refused {
        assert!(
            matches!(
                error.downcast_ref::<tenancy::Error>(),
                Some(tenancy::Error::TenantScopeLostItsConnection { tenant, .. }) if tenant == "acme"
            ),
            "{error}"
        );
    }
}

#[laravel::test(app = create)]
async fn the_central_connection_asked_for_on_purpose_still_sees_everything(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let (acme, _) = two_tenants_with_a_project_each().await;

    let seen = Tenancy::run(&acme, async {
        assert!(!Tenancy::in_central());
        let all = Tenancy::central(async {
            assert!(Tenancy::in_central());
            db::table("projects").count().await.unwrap()
        })
        .await;
        // The mark ends with the block.
        assert!(!Tenancy::in_central());
        all
    })
    .await
    .unwrap();

    assert_eq!(seen, 2, "an administrator's view, on purpose");
}

#[laravel::test(app = create)]
async fn the_central_mark_nests_and_does_not_reach_a_tenant_scope_inside_it(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let (acme, beta) = two_tenants_with_a_project_each().await;

    Tenancy::central(async {
        Tenancy::central(async { assert!(Tenancy::in_central()) }).await;
        assert!(Tenancy::in_central(), "still inside the outer one");
        // A tenant scope inside is still isolated by the policies.
        assert_eq!(Tenancy::run(&beta, visible("projects")).await.unwrap(), 1);
    })
    .await;
    assert!(!Tenancy::in_central());
    let _ = acme;
}

#[laravel::test(app = create)]
async fn queries_that_do_not_name_a_tenant_table_are_not_affected(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    two_tenants_with_a_project_each().await;

    laravel::context::add(Tenancy::CONTEXT_KEY, "acme".to_owned());
    // The package's own tables, and a name that only looks like a tenant table.
    let tenants = tenancy::Tenant::query().get().await;
    let strings = db::query!("SELECT 'projects' AS name")
        .scalar::<String>()
        .await;
    laravel::context::forget(Tenancy::CONTEXT_KEY);

    assert_eq!(tenants.unwrap().len(), 2);
    assert_eq!(strings.unwrap().as_deref(), Some("projects"));
}

#[laravel::test(app = create)]
async fn administration_works_from_inside_a_tenant_scope(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let (acme, _) = two_tenants_with_a_project_each().await;

    Tenancy::run(&acme, async {
        // Both read and write tenant tables on the central connection, which is their job.
        assert_eq!(Rls::plan().await.unwrap().len(), 3);
        Rls::sync().await.unwrap();
        Tenants::delete("beta").await.unwrap();
    })
    .await
    .unwrap();

    assert_eq!(
        all_rows("projects").await,
        1,
        "beta's rows are gone, acme's stay"
    );
}

#[laravel::test(app = create)]
async fn a_table_added_later_is_guarded_after_the_next_sync(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    two_tenants_with_a_project_each().await;
    admin("CREATE TABLE attachments (id bigserial PRIMARY KEY, comment_id bigint NOT NULL REFERENCES comments(id), name text)").await;

    laravel::context::add(Tenancy::CONTEXT_KEY, "acme".to_owned());
    let before = db::table("attachments").count().await;
    laravel::context::forget(Tenancy::CONTEXT_KEY);
    assert!(before.is_ok(), "not known yet, so not guarded");

    Rls::sync().await.unwrap();

    laravel::context::add(Tenancy::CONTEXT_KEY, "acme".to_owned());
    let after = db::table("attachments").count().await;
    laravel::context::forget(Tenancy::CONTEXT_KEY);
    assert!(after.is_err(), "known now");
}

#[laravel::test(app = without_the_guard)]
async fn the_guard_can_be_turned_off(app: Application) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    two_tenants_with_a_project_each().await;

    laravel::context::add(Tenancy::CONTEXT_KEY, "acme".to_owned());
    let seen = db::table("projects").count().await;
    laravel::context::forget(Tenancy::CONTEXT_KEY);

    assert_eq!(
        seen.unwrap(),
        2,
        "without the guard the lost scope sees every row"
    );
}

#[laravel::test(app = with_queue)]
async fn a_job_without_the_tenant_middleware_is_refused_and_one_with_it_sees_only_its_tenant(
    app: Application,
) {
    if !common::rls_available() {
        return;
    }
    ready(&app).await;
    let (acme, _) = two_tenants_with_a_project_each().await;

    Tenancy::run(&acme, async {
        CountForgetful {
            label: "forgetful".into(),
        }
        .dispatch()
        .await
        .unwrap();
        CountScoped {
            label: "scoped".into(),
        }
        .dispatch()
        .await
        .unwrap();
    })
    .await
    .unwrap();
    app.command("queue:work --stop-when-empty")
        .await
        .assert_successful();

    let seen = outcomes();
    assert!(
        seen.iter().any(|line| line.starts_with("forgetful:refused")
            && line.contains("lost its tenant connection")),
        "{seen:?}"
    );
    assert!(seen.iter().any(|line| line == "scoped:saw 1"), "{seen:?}");
    assert!(
        !seen.iter().any(|line| line == "forgetful:saw 2"),
        "the forgetful job must not have read both tenants' rows: {seen:?}"
    );
}
