mod common;

use laravel::db;
use laravel::event::Event;
use laravel::model::{Created, Updated, create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use std::sync::Mutex;
use tenancy::{ResourceSync, Tenancy, Tenants};

/// The central copy of a member: lives in the `central` database.
#[model(table = "members", connection = "central")]
pub struct CentralMember {
    pub id: i64,
    pub global_id: String,
    pub name: String,
    pub email: String,
    pub password: String,
    pub role: Option<String>,
    pub deleted_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The tenant copy: no connection, so it follows the tenant scope.
#[model(table = "members")]
pub struct Member {
    pub id: i64,
    pub global_id: String,
    pub name: String,
    pub email: String,
    pub password: String,
    pub role: String,
    pub deleted_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Global ids whose central model fired an `Updated` event: syncing must never cause one.
static CENTRAL_UPDATES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The same for the tenant model, and for `Created`.
static TENANT_UPDATES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static TENANT_CREATES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// `kind:tenant:global_id` of every resource event.
static RESOURCE_EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn sync() -> ResourceSync<CentralMember, Member> {
    ResourceSync::new()
        .columns(["name", "email", "deleted_at"])
        .creation_columns(["password"])
        .tenant_default("role", "member")
        .central_default("role", "from-tenant")
}

fn register(app: &mut laravel::container::Registrar) {
    register_with(app, sync());
}

fn register_queued(app: &mut laravel::container::Registrar) {
    register_with(app, sync().queued());
}

fn register_with(
    app: &mut laravel::container::Registrar,
    sync: ResourceSync<CentralMember, Member>,
) {
    sync.register(app);
    app.events()
        .listen_at_dispatch(|event: Event<Updated<CentralMember>>| {
            let gid = event.model.global_id.clone();
            async move {
                CENTRAL_UPDATES.lock().unwrap().push(gid);
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<Updated<Member>>| {
            let gid = event.model.global_id.clone();
            async move {
                TENANT_UPDATES.lock().unwrap().push(gid);
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<Created<Member>>| {
            let gid = event.model.global_id.clone();
            async move {
                TENANT_CREATES.lock().unwrap().push(gid);
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<tenancy::ResourceAttached>| {
            let line = format!("attached:{}:{}", event.tenant_id, event.global_id);
            async move {
                RESOURCE_EVENTS.lock().unwrap().push(line);
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<tenancy::ResourceDetached>| {
            let line = format!("detached:{}:{}", event.tenant_id, event.global_id);
            async move {
                RESOURCE_EVENTS.lock().unwrap().push(line);
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<tenancy::ResourceSynced>| {
            let line = format!(
                "synced:{}:{}",
                event.tenant_id.as_deref().unwrap_or("central"),
                event.global_id
            );
            async move {
                RESOURCE_EVENTS.lock().unwrap().push(line);
                Ok(())
            }
        });
}

fn create_app() -> Application {
    common::with_resources(register).create()
}

fn seen(list: &Mutex<Vec<String>>, needle: &str) -> usize {
    list.lock()
        .unwrap()
        .iter()
        .filter(|line| line.as_str() == needle)
        .count()
}

/// A global id that is unique to the test, so the shared statics do not mix tests up.
fn gid(label: &str) -> String {
    format!("{label}-{}", laravel::str::uuid7())
}

async fn new_central(global_id: &str, name: &str) -> CentralMember {
    create!(CentralMember {
        global_id: global_id.to_owned(),
        name: name.to_owned(),
        email: format!("{name}@example.test"),
        password: "central-secret".to_owned(),
        role: None
    })
    .await
    .unwrap()
}

async fn central(global_id: &str) -> Option<CentralMember> {
    CentralMember::query()
        .filter(CentralMember::global_id.eq(global_id.to_owned()))
        .first()
        .await
        .unwrap()
}

async fn in_tenant(tenant: &str, global_id: &str) -> Option<Member> {
    Tenancy::run_for(tenant, async {
        Member::query()
            .filter(Member::global_id.eq(global_id.to_owned()))
            .first()
            .await
            .unwrap()
    })
    .await
    .unwrap()
}

async fn mappings(global_id: &str) -> Vec<String> {
    db::table("tenant_resources")
        .connection(tenancy::CENTRAL_CONNECTION)
        .filter(db::col("resource_global_id").eq(global_id.to_owned()))
        .order_by("tenant_id")
        .pluck::<String>("tenant_id")
        .await
        .unwrap()
}

async fn rename_in_tenant(tenant: &str, global_id: &str, name: &str) {
    Tenancy::run_for(tenant, async {
        let mut member = Member::query()
            .filter(Member::global_id.eq(global_id.to_owned()))
            .sole()
            .await
            .unwrap();
        laravel::model::update!(member {
            name: name.to_owned()
        })
        .await
        .unwrap();
    })
    .await
    .unwrap();
}

#[laravel::test(app = create_app)]
async fn attach_copies_the_synced_and_creation_columns_and_the_tenant_default(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("attach");
    let ada = new_central(&id, "ada").await;

    sync().attach(&ada, "acme").await.unwrap();

    let copy = in_tenant("acme", &id).await.expect("the copy exists");
    assert_eq!(copy.name, "ada");
    assert_eq!(copy.email, "ada@example.test");
    assert_eq!(copy.password, "central-secret", "creation column copied");
    assert_eq!(copy.role, "member", "tenant default applied");
    assert_eq!(mappings(&id).await, ["acme"]);
    assert_eq!(sync().tenants_of(&ada).await.unwrap(), ["acme"]);
    assert_eq!(seen(&RESOURCE_EVENTS, &format!("attached:acme:{id}")), 1);
}

#[laravel::test(app = create_app)]
async fn attach_twice_keeps_one_copy_and_one_mapping(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("twice");
    let ada = new_central(&id, "ada").await;

    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "acme").await.unwrap();

    let copies = Tenancy::run_for("acme", async {
        Member::query()
            .filter(Member::global_id.eq(id.clone()))
            .count()
            .await
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(copies, 1);
    assert_eq!(mappings(&id).await, ["acme"]);
}

#[laravel::test(app = create_app)]
async fn central_changes_reach_every_attached_tenant_and_only_those(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta", "gamma"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("fanout");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    laravel::model::update!(ada {
        name: "Ada Lovelace".to_owned()
    })
    .await
    .unwrap();

    assert_eq!(in_tenant("acme", &id).await.unwrap().name, "Ada Lovelace");
    assert_eq!(in_tenant("beta", &id).await.unwrap().name, "Ada Lovelace");
    assert!(
        in_tenant("gamma", &id).await.is_none(),
        "a tenant that was not attached never gets a copy"
    );
}

#[laravel::test(app = create_app)]
async fn columns_that_are_not_synced_do_not_travel(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("unsynced");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();

    // The tenant copy drifts on purpose, behind the sync's back: its own password, and a name
    // that no longer matches. A change to a column that is not synced must not repair it.
    Tenancy::run_for("acme", async {
        db::table("members")
            .filter(db::col("global_id").eq(id.clone()))
            .update(
                db::Values::new()
                    .set("password", "tenant-secret")
                    .set("name", "drifted"),
            )
            .await
            .unwrap();
    })
    .await
    .unwrap();
    laravel::model::update!(ada {
        password: "changed-centrally".to_owned()
    })
    .await
    .unwrap();

    let copy = in_tenant("acme", &id).await.unwrap();
    assert_eq!(
        copy.password, "tenant-secret",
        "a creation column is not synced after creation"
    );
    assert_eq!(
        copy.name, "drifted",
        "a change to a column that is not synced does not trigger a sync"
    );
}

#[laravel::test(app = create_app)]
async fn a_change_in_a_tenant_reaches_central_and_the_other_tenants(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta", "gamma"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("upstream");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    rename_in_tenant("acme", &id, "Ada from acme").await;

    assert_eq!(central(&id).await.unwrap().name, "Ada from acme");
    assert_eq!(in_tenant("beta", &id).await.unwrap().name, "Ada from acme");
    assert!(in_tenant("gamma", &id).await.is_none());
}

#[laravel::test(app = create_app)]
async fn syncing_does_not_fire_model_events_so_it_cannot_loop(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("noloop");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    // central -> tenants
    laravel::model::update!(ada {
        name: "one".to_owned()
    })
    .await
    .unwrap();
    assert_eq!(seen(&CENTRAL_UPDATES, &id), 1, "only the write we made");
    assert_eq!(
        seen(&TENANT_UPDATES, &id),
        0,
        "the copies were not updated through events"
    );

    // tenant -> central and other tenants
    rename_in_tenant("acme", &id, "two").await;
    assert_eq!(seen(&TENANT_UPDATES, &id), 1, "only the write we made");
    assert_eq!(
        seen(&CENTRAL_UPDATES, &id),
        1,
        "the central write raised no event"
    );
    assert_eq!(seen(&RESOURCE_EVENTS, &format!("synced:central:{id}")), 1);
    // beta was written three times: by attach, by the central change, by acme's change.
    assert_eq!(seen(&RESOURCE_EVENTS, &format!("synced:beta:{id}")), 3);
    // acme was written by attach and by the central change, but not by its own change.
    assert_eq!(seen(&RESOURCE_EVENTS, &format!("synced:acme:{id}")), 2);
}

#[laravel::test(app = create_app)]
async fn a_row_created_in_a_tenant_appears_in_central_and_maps_the_tenant(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("born");
    Tenancy::run_for("acme", async {
        create!(Member {
            global_id: id.clone(),
            name: "grace".to_owned(),
            email: "grace@example.test".to_owned(),
            password: "tenant-secret".to_owned(),
            role: "admin".to_owned()
        })
        .await
        .unwrap();
    })
    .await
    .unwrap();

    let row = central(&id).await.expect("created centrally");
    assert_eq!(
        (row.name.as_str(), row.password.as_str()),
        ("grace", "tenant-secret")
    );
    assert_eq!(mappings(&id).await, ["acme"]);
    assert_eq!(
        row.role.as_deref(),
        Some("from-tenant"),
        "central default applied"
    );
    assert!(
        in_tenant("beta", &id).await.is_none(),
        "other tenants are not attached just because a row appeared"
    );
    assert_eq!(
        in_tenant("acme", &id).await.unwrap().role,
        "admin",
        "the tenant's own row is untouched"
    );
}

#[laravel::test(app = create_app)]
async fn deleting_the_central_row_deletes_every_copy_and_mapping(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("gone");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    ada.delete().await.unwrap();

    assert!(central(&id).await.is_none());
    assert!(in_tenant("acme", &id).await.is_none());
    assert!(in_tenant("beta", &id).await.is_none());
    assert!(mappings(&id).await.is_empty());
}

#[laravel::test(app = create_app)]
async fn deleting_a_tenant_copy_only_forgets_that_tenant(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("leave");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    Tenancy::run_for("acme", async {
        Member::query()
            .filter(Member::global_id.eq(id.clone()))
            .sole()
            .await
            .unwrap()
            .delete()
            .await
            .unwrap();
    })
    .await
    .unwrap();

    assert!(central(&id).await.is_some(), "the central row stays");
    assert!(in_tenant("beta", &id).await.is_some(), "other copies stay");
    assert_eq!(mappings(&id).await, ["beta"]);

    // acme is no longer attached: central changes neither reach it nor recreate the copy.
    laravel::model::update!(ada {
        name: "renamed".to_owned()
    })
    .await
    .unwrap();
    assert!(in_tenant("acme", &id).await.is_none());
    assert_eq!(in_tenant("beta", &id).await.unwrap().name, "renamed");
}

#[laravel::test(app = create_app)]
async fn detach_removes_the_copy_and_the_mapping_but_not_the_central_row(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("detach");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    sync().detach(&ada, "acme").await.unwrap();

    assert!(in_tenant("acme", &id).await.is_none());
    assert!(in_tenant("beta", &id).await.is_some());
    assert!(central(&id).await.is_some());
    assert_eq!(mappings(&id).await, ["beta"]);
    assert_eq!(seen(&RESOURCE_EVENTS, &format!("detached:acme:{id}")), 1);
}

#[laravel::test(app = create_app)]
async fn a_failed_attach_leaves_no_mapping(app: Application) {
    common::prepare(&app).await;
    let id = gid("ghost");
    let ada = new_central(&id, "ada").await;

    // No such tenant: its database does not exist, so the copy cannot be made.
    assert!(sync().attach(&ada, "ghost").await.is_err());

    assert!(mappings(&id).await.is_empty());
    assert_eq!(seen(&RESOURCE_EVENTS, &format!("attached:ghost:{id}")), 0);
}

#[laravel::test(app = create_app)]
async fn deleting_a_tenant_removes_its_mappings_and_keeps_the_others(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("tenantdel");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    Tenants::delete("acme").await.unwrap();

    assert_eq!(mappings(&id).await, ["beta"]);
    assert!(central(&id).await.is_some());
}

#[laravel::test(app = create_app)]
async fn one_broken_tenant_does_not_stop_the_others(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "broken", "zeta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("partial");
    let mut ada = new_central(&id, "ada").await;
    for tenant in ["acme", "broken", "zeta"] {
        sync().attach(&ada, tenant).await.unwrap();
    }
    Tenancy::run_for("broken", async {
        db::query!("DROP TABLE members").statement().await.unwrap();
    })
    .await
    .unwrap();

    let result = laravel::model::update!(ada {
        name: "changed".to_owned()
    })
    .await;

    assert!(result.is_err(), "the failure is reported");
    assert_eq!(in_tenant("acme", &id).await.unwrap().name, "changed");
    assert_eq!(
        in_tenant("zeta", &id).await.unwrap().name,
        "changed",
        "a tenant after the broken one is still synced"
    );
}

#[laravel::test(app = create_app)]
async fn the_tenant_scope_is_restored_after_syncing_into_other_tenants(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("scope");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    Tenancy::run_for("acme", async {
        let mut member = Member::query()
            .filter(Member::global_id.eq(id.clone()))
            .sole()
            .await
            .unwrap();
        laravel::model::update!(member {
            name: "scoped".to_owned()
        })
        .await
        .unwrap();

        // The sync visited beta from inside acme; we must be back in acme.
        assert_eq!(Tenancy::tenant_id().as_deref(), Some("acme"));
        let name = Member::query()
            .filter(Member::global_id.eq(id.clone()))
            .sole()
            .await
            .unwrap()
            .name;
        assert_eq!(name, "scoped");
    })
    .await
    .unwrap();
}

#[laravel::test(app = create_app)]
async fn a_tenant_model_saved_outside_a_tenant_is_not_synced(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("outside");

    // The `members` table also exists centrally, so this write works, but it is no tenant copy.
    create!(Member {
        global_id: id.clone(),
        name: "stray".to_owned(),
        email: "stray@example.test".to_owned(),
        password: "x".to_owned(),
        role: "member".to_owned()
    })
    .await
    .unwrap();

    assert!(mappings(&id).await.is_empty());
    assert!(in_tenant("acme", &id).await.is_none());
}

#[laravel::test(app = create_app)]
async fn a_row_without_a_global_id_is_reported(app: Application) {
    common::prepare(&app).await;
    let result = create!(CentralMember {
        global_id: String::new(),
        name: "nobody".to_owned(),
        email: "n@example.test".to_owned(),
        password: "x".to_owned(),
        role: None
    })
    .await;

    let message = result.unwrap_err().to_string();
    assert!(message.contains("global id"), "{message}");
}

#[laravel::test(app = create_app)]
async fn generated_global_ids_are_unique(app: Application) {
    common::prepare(&app).await;
    let a = tenancy::generate_global_id();
    let b = tenancy::generate_global_id();
    assert_ne!(a, b);
    assert!(!a.is_empty());
}

fn register_with_unknown_column(app: &mut laravel::container::Registrar) {
    ResourceSync::<CentralMember, Member>::new()
        .columns(["name", "no_such_column"])
        .register(app);
}

#[test]
#[should_panic(expected = "no_such_column")]
fn a_description_that_does_not_match_the_models_fails_at_boot() {
    let _ = common::with_resources(register_with_unknown_column).create();
}

fn register_without_columns(app: &mut laravel::container::Registrar) {
    ResourceSync::<CentralMember, Member>::new().register(app);
}

#[test]
#[should_panic(expected = "no synced columns")]
fn a_description_without_columns_fails_at_boot() {
    let _ = common::with_resources(register_without_columns).create();
}

#[laravel::test(app = create_app)]
async fn a_tenant_change_to_a_column_that_is_not_synced_does_not_sync(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("tenantunsynced");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();
    // The central copy drifts behind the sync's back.
    db::table("members")
        .connection(tenancy::CENTRAL_CONNECTION)
        .filter(db::col("global_id").eq(id.clone()))
        .update(db::Values::new().set("name", "central-drift"))
        .await
        .unwrap();

    Tenancy::run_for("acme", async {
        let mut member = Member::query()
            .filter(Member::global_id.eq(id.clone()))
            .sole()
            .await
            .unwrap();
        laravel::model::update!(member {
            role: "admin".to_owned()
        })
        .await
        .unwrap();
    })
    .await
    .unwrap();

    assert_eq!(central(&id).await.unwrap().name, "central-drift");
    assert_eq!(in_tenant("beta", &id).await.unwrap().role, "member");
}

#[laravel::test(app = create_app)]
async fn a_broken_tenant_on_central_delete_is_reported_and_stays_mapped(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "broken"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("deletepartial");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "broken").await.unwrap();
    Tenancy::run_for("broken", async {
        db::query!("DROP TABLE members").statement().await.unwrap();
    })
    .await
    .unwrap();

    assert!(ada.delete().await.is_err(), "the failure is reported");

    assert!(
        in_tenant("acme", &id).await.is_none(),
        "healthy copies are deleted"
    );
    assert_eq!(
        mappings(&id).await,
        ["acme", "broken"],
        "mappings are kept so the delete can be retried"
    );
}

#[laravel::test(app = create_app)]
async fn syncing_refreshes_updated_at_of_the_copy(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("stamp");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    let long_ago = Timestamp::now() - std::time::Duration::from_secs(86_400);
    Tenancy::run_for("acme", async {
        db::table("members")
            .filter(db::col("global_id").eq(id.clone()))
            .update(db::Values::new().set("updated_at", long_ago))
            .await
            .unwrap();
    })
    .await
    .unwrap();

    laravel::model::update!(ada {
        name: "later".to_owned()
    })
    .await
    .unwrap();

    let copy = in_tenant("acme", &id).await.unwrap();
    assert!(copy.updated_at > long_ago, "updated_at moved forward");
}

// ---- soft deletes: `deleted_at` is a synced column like any other

#[laravel::test(app = create_app)]
async fn a_soft_delete_and_its_restore_travel_like_any_other_column(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("soft");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    let when = Timestamp::now();
    laravel::model::update!(ada {
        deleted_at: Some(when)
    })
    .await
    .unwrap();
    for tenant in ["acme", "beta"] {
        let copy = in_tenant(tenant, &id)
            .await
            .expect("the copy is still there");
        assert!(copy.deleted_at.is_some(), "{tenant}: soft deleted");
    }

    laravel::model::update!(ada { deleted_at: None })
        .await
        .unwrap();
    for tenant in ["acme", "beta"] {
        let copy = in_tenant(tenant, &id).await.unwrap();
        assert!(copy.deleted_at.is_none(), "{tenant}: restored");
    }
}

#[laravel::test(app = create_app)]
async fn a_soft_delete_in_a_tenant_reaches_central_and_the_other_tenants(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("softtenant");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    Tenancy::run_for("acme", async {
        let mut member = Member::query()
            .filter(Member::global_id.eq(id.clone()))
            .sole()
            .await
            .unwrap();
        laravel::model::update!(member {
            deleted_at: Some(Timestamp::now())
        })
        .await
        .unwrap();
    })
    .await
    .unwrap();

    assert!(central(&id).await.unwrap().deleted_at.is_some());
    assert!(in_tenant("beta", &id).await.unwrap().deleted_at.is_some());
}

#[laravel::test(app = create_app)]
async fn a_real_delete_is_the_force_delete_and_removes_the_copies(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("force");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    laravel::model::update!(ada {
        deleted_at: Some(Timestamp::now())
    })
    .await
    .unwrap();
    assert!(
        in_tenant("acme", &id).await.is_some(),
        "soft deleted, not gone"
    );

    // `delete` on the model removes the row, which is what `forceDelete` is in PHP.
    central(&id).await.unwrap().delete().await.unwrap();

    assert!(in_tenant("acme", &id).await.is_none());
    assert!(mappings(&id).await.is_empty());
}

// ---- bulk writes raise no model events: resync by hand

#[laravel::test(app = create_app)]
async fn a_bulk_write_is_not_synced_until_it_is_resynced(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("bulk");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    db::table("members")
        .connection(tenancy::CENTRAL_CONNECTION)
        .filter(db::col("global_id").eq(id.clone()))
        .update(db::Values::new().set("name", "bulk renamed"))
        .await
        .unwrap();
    assert_eq!(
        in_tenant("acme", &id).await.unwrap().name,
        "ada",
        "no event, no sync"
    );

    let row = central(&id).await.unwrap();
    sync().resync_from_central(&row).await.unwrap();

    for tenant in ["acme", "beta"] {
        assert_eq!(
            in_tenant(tenant, &id).await.unwrap().name,
            "bulk renamed",
            "{tenant}"
        );
    }
}

#[laravel::test(app = create_app)]
async fn a_bulk_write_in_a_tenant_is_resynced_from_that_tenant(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("bulktenant");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    let row = Tenancy::run_for("acme", async {
        db::table("members")
            .filter(db::col("global_id").eq(id.clone()))
            .update(db::Values::new().set("name", "from acme"))
            .await
            .unwrap();
        let row = Member::query()
            .filter(Member::global_id.eq(id.clone()))
            .sole()
            .await
            .unwrap();
        sync().resync_from_tenant(&row).await.unwrap();
        row
    })
    .await
    .unwrap();

    assert_eq!(central(&id).await.unwrap().name, "from acme");
    assert_eq!(in_tenant("beta", &id).await.unwrap().name, "from acme");

    // Outside a tenant scope there is nothing to push from.
    let error = sync().resync_from_tenant(&row).await.unwrap_err();
    assert!(error.to_string().contains("tenant scope"), "{error}");
}

// ---- queued syncing

fn queued_app() -> Application {
    common::with_resources_and_queue(register_queued).create()
}

fn queued_on_the_sync_queue() -> Application {
    common::with_resources(register_queued).create()
}

async fn work(app: &Application) {
    app.command("queue:work --stop-when-empty")
        .await
        .assert_successful();
}

#[laravel::test(app = queued_app)]
async fn a_queued_change_reaches_the_copies_when_the_worker_runs(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("qchange");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    laravel::model::update!(ada {
        name: "queued rename".to_owned()
    })
    .await
    .unwrap();

    assert_eq!(
        in_tenant("acme", &id).await.unwrap().name,
        "ada",
        "not yet: only queued"
    );
    work(&app).await;
    for tenant in ["acme", "beta"] {
        assert_eq!(
            in_tenant(tenant, &id).await.unwrap().name,
            "queued rename",
            "{tenant}"
        );
    }
    assert_eq!(
        seen(&RESOURCE_EVENTS, &format!("synced:acme:{id}")),
        2,
        "attach, then the job"
    );
}

#[laravel::test(app = queued_app)]
async fn a_tenants_change_reaches_central_at_once_and_the_others_through_the_queue(
    app: Application,
) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("qtenant");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    rename_in_tenant("acme", &id, "from acme").await;

    assert_eq!(
        central(&id).await.unwrap().name,
        "from acme",
        "central is inside the write"
    );
    assert_eq!(
        in_tenant("beta", &id).await.unwrap().name,
        "ada",
        "beta waits for the worker"
    );
    work(&app).await;
    assert_eq!(in_tenant("beta", &id).await.unwrap().name, "from acme");
    assert_eq!(in_tenant("acme", &id).await.unwrap().name, "from acme");
}

#[laravel::test(app = queued_app)]
async fn a_queued_delete_removes_each_copy_and_its_mapping_in_the_worker(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "beta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("qdelete");
    let ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();
    sync().attach(&ada, "beta").await.unwrap();

    ada.delete().await.unwrap();

    assert!(in_tenant("acme", &id).await.is_some(), "not yet");
    assert_eq!(mappings(&id).await, ["acme", "beta"]);
    work(&app).await;
    assert!(in_tenant("acme", &id).await.is_none());
    assert!(in_tenant("beta", &id).await.is_none());
    assert!(mappings(&id).await.is_empty());
}

#[laravel::test(app = queued_app)]
async fn a_broken_tenant_fails_its_own_job_and_nobody_elses(app: Application) {
    common::prepare(&app).await;
    for tenant in ["acme", "broken", "zeta"] {
        Tenants::create(tenant, &[]).await.unwrap();
    }
    let id = gid("qbroken");
    let mut ada = new_central(&id, "ada").await;
    for tenant in ["acme", "broken", "zeta"] {
        sync().attach(&ada, tenant).await.unwrap();
    }
    Tenancy::run_for("broken", async {
        db::query!("DROP TABLE members").statement().await.unwrap();
    })
    .await
    .unwrap();

    // Unlike the inline sync, the writer is not told: the failure belongs to the broken tenant's job.
    laravel::model::update!(ada {
        name: "queued".to_owned()
    })
    .await
    .expect("the write succeeds");
    for _ in 0..4 {
        app.command("queue:work --stop-when-empty").await;
    }

    assert_eq!(in_tenant("acme", &id).await.unwrap().name, "queued");
    assert_eq!(in_tenant("zeta", &id).await.unwrap().name, "queued");
}

#[laravel::test(app = queued_app)]
async fn a_job_for_a_row_that_is_gone_does_nothing_and_the_delete_still_cleans_up(
    app: Application,
) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("qgone");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();

    laravel::model::update!(ada {
        name: "renamed".to_owned()
    })
    .await
    .unwrap();
    ada.delete().await.unwrap();
    app.command("queue:work --stop-when-empty")
        .await
        .assert_successful()
        .assert_error_output_missing("failed");

    assert!(
        in_tenant("acme", &id).await.is_none(),
        "the copy is gone, not rewritten"
    );
    assert!(mappings(&id).await.is_empty());
}

#[laravel::test(app = queued_on_the_sync_queue)]
async fn on_the_sync_queue_a_queued_resource_is_immediate(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let id = gid("qsync");
    let mut ada = new_central(&id, "ada").await;
    sync().attach(&ada, "acme").await.unwrap();

    laravel::model::update!(ada {
        name: "at once".to_owned()
    })
    .await
    .unwrap();

    assert_eq!(in_tenant("acme", &id).await.unwrap().name, "at once");
}
