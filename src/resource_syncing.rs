//! Resource syncing (`ResourceSyncing` in the PHP package): a row that exists in the central
//! database and in the databases of some tenants, kept equal in all of them.
//!
//! Two models describe it: the central one (`#[model(connection = "central")]`) and the tenant
//! one (no connection, so it follows the tenant scope). Both have a global id column with the
//! same value in every copy, and a list of columns to keep in sync. The table `tenant_resources`
//! records which tenants hold a copy.
//!
//! ```ignore
//! ResourceSync::<CentralMember, TenantMember>::new()
//!     .columns(["name", "email"])
//!     .tenant_default("role", "member")
//!     .register(app);   // in a provider's `register`
//! ```
//!
//! What follows what:
//!
//! | Write | Effect |
//! |---|---|
//! | central row created or changed | the copy in every attached tenant is updated (or created) |
//! | tenant row created or changed | the central row is updated (or created), the tenant is attached, and the other tenants' copies are updated |
//! | central row deleted | every copy is deleted and the mappings removed |
//! | tenant row deleted | only that tenant's mapping is removed |
//!
//! Syncing writes with the query builder, which dispatches no model events and runs no hooks, so
//! a synced write can never trigger another sync. The same goes for your own bulk writes
//! (`query().update(..)`): the framework emits no model events for them, so they are not synced
//! until you call `resync_from_central` or `resync_from_tenant`.

use crate::config::CENTRAL_CONNECTION;
use crate::events::{ResourceAttached, ResourceDetached, ResourceSynced};
use crate::tenancy::Tenancy;
use laravel::db::{self, Value, Values, col};
use laravel::event::Event;
use laravel::model::{Created, Deleted, Model, Updated};
use laravel::queue::{Queueable, job};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use std::marker::PhantomData;
use std::sync::Arc;

/// The mapping table, in the central database.
const MAPPINGS: &str = "tenant_resources";

/// The description of one synced resource: its central model `C` and its tenant model `T`.
pub struct ResourceSync<C: Model, T: Model> {
    spec: Arc<Spec>,
    models: PhantomData<fn() -> (C, T)>,
}

impl<C: Model, T: Model> Clone for ResourceSync<C, T> {
    fn clone(&self) -> Self {
        Self {
            spec: Arc::clone(&self.spec),
            models: PhantomData,
        }
    }
}

struct Spec {
    resource: String,
    global_id: String,
    columns: Vec<String>,
    creation_columns: Vec<String>,
    central_defaults: Vec<(String, Value<'static>)>,
    tenant_defaults: Vec<(String, Value<'static>)>,
    central: Side,
    tenant: Side,
    queued: bool,
}

/// What the sync needs to know about one of the two tables.
struct Side {
    table: &'static str,
    columns: Vec<&'static str>,
    created_at: Option<&'static str>,
    updated_at: Option<&'static str>,
}

impl Side {
    fn of<M: Model>() -> Self {
        Self {
            table: M::META.table,
            columns: M::META.columns.iter().map(|field| field.name).collect(),
            created_at: M::META.created_at.as_ref().map(|stamp| stamp.name),
            updated_at: M::META.updated_at.as_ref().map(|stamp| stamp.name),
        }
    }

    fn has(&self, column: &str) -> bool {
        self.columns.contains(&column)
    }
}

/// The global id of one resource: as text for the mapping table, and as the value the model
/// holds, for the `WHERE` of the table it is looked up in.
#[derive(Clone)]
struct GlobalId {
    text: String,
    value: Value<'static>,
}

impl<C: Model, T: Model> Default for ResourceSync<C, T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Model, T: Model> ResourceSync<C, T> {
    /// A resource named after the central model, with the global id in `global_id`. Add the
    /// columns to keep in sync with [`columns`](Self::columns).
    pub fn new() -> Self {
        Self {
            spec: Arc::new(Spec {
                resource: C::META.morph.to_owned(),
                global_id: "global_id".to_owned(),
                columns: Vec::new(),
                creation_columns: Vec::new(),
                central_defaults: Vec::new(),
                tenant_defaults: Vec::new(),
                central: Side::of::<C>(),
                tenant: Side::of::<T>(),
                queued: false,
            }),
            models: PhantomData,
        }
    }

    fn edit(mut self, change: impl FnOnce(&mut Spec)) -> Self {
        // The spec is private to this builder until `register`, so the Arc is never shared here.
        if let Some(spec) = Arc::get_mut(&mut self.spec) {
            change(spec);
        }
        self
    }

    /// The name stored in the mapping table. Defaults to the central model's morph name.
    #[must_use]
    pub fn resource(self, name: impl Into<String>) -> Self {
        self.edit(|spec| spec.resource = name.into())
    }

    /// The column that holds the global id in both tables (default `global_id`). It must be a
    /// text, integer, UUID or ULID column, and it must be set before a row is saved: see
    /// [`generate_global_id`].
    #[must_use]
    pub fn global_id(self, column: impl Into<String>) -> Self {
        self.edit(|spec| spec.global_id = column.into())
    }

    /// The columns kept equal in both directions. Both models must have them.
    #[must_use]
    pub fn columns<S: Into<String>>(self, columns: impl IntoIterator<Item = S>) -> Self {
        self.edit(|spec| spec.columns = columns.into_iter().map(Into::into).collect())
    }

    /// Columns copied only when a row is created in the other database, not on later updates
    /// (`getCreationAttributes` in PHP). Both models must have them.
    #[must_use]
    pub fn creation_columns<S: Into<String>>(self, columns: impl IntoIterator<Item = S>) -> Self {
        self.edit(|spec| spec.creation_columns = columns.into_iter().map(Into::into).collect())
    }

    /// A value for `column` of the tenant model, used when a copy is created in a tenant.
    #[must_use]
    pub fn tenant_default<V: Into<Value<'static>>>(
        self,
        column: impl Into<String>,
        value: V,
    ) -> Self {
        self.edit(|spec| spec.tenant_defaults.push((column.into(), value.into())))
    }

    /// A value for `column` of the central model, used when a row is created centrally from a
    /// tenant's.
    #[must_use]
    pub fn central_default<V: Into<Value<'static>>>(
        self,
        column: impl Into<String>,
        value: V,
    ) -> Self {
        self.edit(|spec| spec.central_defaults.push((column.into(), value.into())))
    }

    /// Spread changes to the tenants with queued jobs, one per tenant, instead of inside the write
    /// that caused them. The write returns as soon as the jobs are queued; a tenant that is slow or
    /// broken delays or fails only its own job (three tries), never the writer or the other
    /// tenants. The cost is that copies catch up when a worker runs, and that errors are not
    /// returned to the writer. A tenant's own change still reaches the central row inside the write.
    ///
    /// Queued syncing needs a text global id (the job carries it as text), a worker, and a queue
    /// pinned to a central connection. With the `sync` queue it is simply immediate.
    #[must_use]
    pub fn queued(self) -> Self {
        self.edit(|spec| spec.queued = true)
    }

    /// Check the description against the two models.
    fn validate(&self) -> Result<(), String> {
        let spec = &self.spec;
        if spec.columns.is_empty() {
            return Err("no synced columns: call `.columns([...])`".to_owned());
        }
        let both = |column: &String, what: &str| -> Result<(), String> {
            for (side, model) in [(&spec.central, "central"), (&spec.tenant, "tenant")] {
                if !side.has(column) {
                    return Err(format!(
                        "{what} `{column}` is not a column of the {model} model (table `{}`)",
                        side.table
                    ));
                }
            }
            Ok(())
        };
        both(&spec.global_id, "the global id column")?;
        for column in spec.columns.iter().chain(&spec.creation_columns) {
            both(column, "the synced column")?;
        }
        for (column, _) in &spec.central_defaults {
            if !spec.central.has(column) {
                return Err(format!("the central default `{column}` is not a column"));
            }
        }
        for (column, _) in &spec.tenant_defaults {
            if !spec.tenant.has(column) {
                return Err(format!("the tenant default `{column}` is not a column"));
            }
        }
        if spec.columns.contains(&spec.global_id) {
            return Err("the global id column cannot also be a synced column".to_owned());
        }
        Ok(())
    }

    /// Listen to the model events of both models. Call it from a provider's `register`. A
    /// description that does not match its models is a mistake in the code, so it panics at boot
    /// with a message that names the problem.
    pub fn register(self, app: &mut laravel::container::Registrar) {
        if let Err(problem) = self.validate() {
            panic!("tenancy: resource `{}`: {problem}", self.spec.resource);
        }

        if self.spec.queued {
            RUNNERS
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    self.spec.resource.clone(),
                    Arc::new(self.clone()) as Arc<dyn Runner>,
                );
        }

        let sync = self.clone();
        app.events()
            .listen_at_dispatch(move |event: Event<Created<C>>| {
                let (sync, model) = (sync.clone(), event.model.clone());
                async move { sync.central_saved(&model).await }
            });
        let sync = self.clone();
        app.events()
            .listen_at_dispatch(move |event: Event<Updated<C>>| {
                let (sync, model) = (sync.clone(), event.model.clone());
                let touched = sync.touches_synced(event.changes.columns());
                async move {
                    if touched {
                        sync.central_saved(&model).await?;
                    }
                    Ok(())
                }
            });
        let sync = self.clone();
        app.events()
            .listen_at_dispatch(move |event: Event<Deleted<C>>| {
                let (sync, model) = (sync.clone(), event.model.clone());
                async move { sync.central_deleted(&model).await }
            });
        let sync = self.clone();
        app.events()
            .listen_at_dispatch(move |event: Event<Created<T>>| {
                let (sync, model) = (sync.clone(), event.model.clone());
                async move { sync.tenant_saved(&model).await }
            });
        let sync = self.clone();
        app.events()
            .listen_at_dispatch(move |event: Event<Updated<T>>| {
                let (sync, model) = (sync.clone(), event.model.clone());
                let touched = sync.touches_synced(event.changes.columns());
                async move {
                    if touched {
                        sync.tenant_saved(&model).await?;
                    }
                    Ok(())
                }
            });
        let sync = self;
        app.events()
            .listen_at_dispatch(move |event: Event<Deleted<T>>| {
                let (sync, model) = (sync.clone(), event.model.clone());
                async move { sync.tenant_deleted(&model).await }
            });
    }

    /// Whether any of the changed columns is one that is kept in sync.
    fn touches_synced<'a>(&self, changed: impl Iterator<Item = &'a str>) -> bool {
        let mut changed = changed;
        changed.any(|name| self.spec.columns.iter().any(|column| column == name))
    }

    // --- Public operations -------------------------------------------------------------------

    /// Give the tenant a copy of a central row and remember it, so later changes reach it. The
    /// copy is created from the synced and creation columns; if it exists already, it is
    /// brought up to date. Dispatches [`ResourceAttached`].
    pub async fn attach(&self, central: &C, tenant_id: &str) -> laravel::Result<()> {
        let id = global_id_of(central, &self.spec.global_id)?;
        let newly_mapped = self.map(tenant_id, &id).await?;
        let copy = self
            .write_in_tenant(tenant_id, &id, central, &self.spec.tenant_defaults)
            .await;
        if let Err(error) = copy {
            // Do not leave a mapping that points at a copy that was never made.
            if newly_mapped {
                self.unmap(Some(tenant_id), &id).await?;
            }
            return Err(error);
        }
        laravel::event::dispatch(ResourceAttached {
            resource: self.spec.resource.clone(),
            global_id: id.text,
            tenant_id: tenant_id.to_owned(),
        })
        .await
    }

    /// Delete the tenant's copy of a central row and forget the mapping. The central row stays.
    /// Dispatches [`ResourceDetached`].
    pub async fn detach(&self, central: &C, tenant_id: &str) -> laravel::Result<()> {
        let id = global_id_of(central, &self.spec.global_id)?;
        self.delete_in_tenant(tenant_id, &id).await?;
        self.unmap(Some(tenant_id), &id).await?;
        laravel::event::dispatch(ResourceDetached {
            resource: self.spec.resource.clone(),
            global_id: id.text,
            tenant_id: tenant_id.to_owned(),
        })
        .await
    }

    /// Push a central row to every tenant that holds a copy, as a model write would. Use it after a
    /// bulk write (`query().update(..)`, `insert`, `upsert`), which the framework raises no model
    /// events for, so nothing was synced by itself. Pass the row as it is now in the database.
    pub async fn resync_from_central(&self, central: &C) -> laravel::Result<()> {
        self.central_saved(central).await
    }

    /// Push a tenant's row to the central database and the other tenants, as a model write would.
    /// Call it inside that tenant's scope, after a bulk write. Outside a tenant scope there is no
    /// tenant to push from, which is an error here (a model event outside one is just ignored).
    pub async fn resync_from_tenant(&self, row: &T) -> laravel::Result<()> {
        if Tenancy::tenant_id().is_none() {
            return Err(laravel::Error::msg(
                "resource syncing: `resync_from_tenant` needs a tenant scope (`Tenancy::run`)",
            ));
        }
        self.tenant_saved(row).await
    }

    /// The ids of the tenants that hold a copy of this central row.
    pub async fn tenants_of(&self, central: &C) -> laravel::Result<Vec<String>> {
        let id = global_id_of(central, &self.spec.global_id)?;
        self.mapped_tenants(&id).await
    }

    // --- Event handlers ----------------------------------------------------------------------

    /// A central row was created or changed: bring every attached tenant's copy up to date.
    async fn central_saved(&self, central: &C) -> laravel::Result<()> {
        let id = global_id_of(central, &self.spec.global_id)?;
        let tenants = self.mapped_tenants(&id).await?;
        self.write_in_tenants(&tenants, &id, central).await
    }

    /// A tenant row was created or changed: update the central row, make sure the tenant is
    /// mapped, then update the copies in the other tenants.
    async fn tenant_saved(&self, row: &T) -> laravel::Result<()> {
        // A tenant model saved outside a tenant scope is not a tenant's copy.
        let Some(current) = Tenancy::tenant_id() else {
            return Ok(());
        };
        let id = global_id_of(row, &self.spec.global_id)?;

        self.write_in_central(&id, row).await?;
        self.map(&current, &id).await?;

        let others: Vec<String> = self
            .mapped_tenants(&id)
            .await?
            .into_iter()
            .filter(|tenant| *tenant != current)
            .collect();
        self.write_in_tenants(&others, &id, row).await
    }

    /// A central row was deleted: delete every copy, then forget all its mappings.
    async fn central_deleted(&self, central: &C) -> laravel::Result<()> {
        let id = global_id_of(central, &self.spec.global_id)?;
        let tenants = self.mapped_tenants(&id).await?;
        let mut first_error = None;
        for tenant in &tenants {
            // Queued: each job deletes the copy and forgets that tenant's mapping.
            let outcome = if self.spec.queued {
                self.queue_job(tenant, &id, true).await
            } else {
                self.delete_in_tenant(tenant, &id).await
            };
            if let Err(error) = outcome {
                first_error.get_or_insert(error);
            }
        }
        if let Some(error) = first_error {
            // Keep the mappings: the copies that survive still need to be found to retry.
            return Err(error);
        }
        if self.spec.queued {
            return Ok(());
        }
        self.unmap(None, &id).await
    }

    /// A tenant row was deleted: only that tenant stops being mapped. The central row stays.
    async fn tenant_deleted(&self, row: &T) -> laravel::Result<()> {
        let Some(current) = Tenancy::tenant_id() else {
            return Ok(());
        };
        let id = global_id_of(row, &self.spec.global_id)?;
        self.unmap(Some(&current), &id).await
    }

    // --- Writes ------------------------------------------------------------------------------

    /// Write the source row into each tenant, all of them even when one fails. Returns the
    /// first error.
    async fn write_in_tenants<S: Model>(
        &self,
        tenants: &[String],
        id: &GlobalId,
        source: &S,
    ) -> laravel::Result<()> {
        let mut first_error = None;
        for tenant in tenants {
            let outcome = if self.spec.queued {
                self.queue_job(tenant, id, false).await
            } else {
                self.write_in_tenant(tenant, id, source, &self.spec.tenant_defaults)
                    .await
            };
            if let Err(error) = outcome {
                tracing::error!(tenant = tenant.as_str(), resource = self.spec.resource.as_str(), %error, "could not sync a resource into a tenant");
                first_error.get_or_insert(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn write_in_tenant<S: Model>(
        &self,
        tenant_id: &str,
        id: &GlobalId,
        source: &S,
        defaults: &[(String, Value<'static>)],
    ) -> laravel::Result<()> {
        let spec = Arc::clone(&self.spec);
        let (update, create) = self.values_from(source, &spec.tenant, defaults, id);
        let table = spec.tenant.table;
        let global_id = spec.global_id.clone();
        let filter_value = id.value.clone();
        Tenancy::run_for(tenant_id, async move {
            upsert(db::table(table), &global_id, filter_value, update, create).await
        })
        .await??;
        laravel::event::dispatch(ResourceSynced {
            resource: self.spec.resource.clone(),
            global_id: id.text.clone(),
            tenant_id: Some(tenant_id.to_owned()),
        })
        .await
    }

    async fn write_in_central<S: Model>(&self, id: &GlobalId, source: &S) -> laravel::Result<()> {
        // Writing the central copy is the point: the central connection is meant, from any scope.
        Tenancy::central(self.write_in_central_connection(id, source)).await
    }

    async fn write_in_central_connection<S: Model>(
        &self,
        id: &GlobalId,
        source: &S,
    ) -> laravel::Result<()> {
        let spec = &self.spec;
        let (update, create) = self.values_from(source, &spec.central, &spec.central_defaults, id);
        upsert(
            db::table(spec.central.table).connection(CENTRAL_CONNECTION),
            &spec.global_id,
            id.value.clone(),
            update,
            create,
        )
        .await?;
        laravel::event::dispatch(ResourceSynced {
            resource: spec.resource.clone(),
            global_id: id.text.clone(),
            tenant_id: None,
        })
        .await
    }

    async fn delete_in_tenant(&self, tenant_id: &str, id: &GlobalId) -> laravel::Result<()> {
        let table = self.spec.tenant.table;
        let global_id = self.spec.global_id.clone();
        let value = id.value.clone();
        Tenancy::run_for(tenant_id, async move {
            db::table(table)
                .filter(col(global_id.as_str()).eq(value))
                .delete()
                .await
        })
        .await??;
        Ok(())
    }

    /// The values to update an existing row of `target` with, and the values to create one with.
    fn values_from<S: Model>(
        &self,
        source: &S,
        target: &Side,
        defaults: &[(String, Value<'static>)],
        id: &GlobalId,
    ) -> (Values, Values) {
        let spec = &self.spec;
        let now = Timestamp::now();

        let synced = pick(source, &spec.columns);
        let mut update = Values::new();
        for (column, value) in &synced {
            update = update.set(column, value.clone());
        }
        if let Some(column) = target.updated_at {
            update = update.set(column, now);
        }

        // Later `set`s replace earlier ones: defaults only fill what the source cannot.
        let mut create = Values::new();
        for (column, value) in defaults {
            create = create.set(column, value.clone());
        }
        for (column, value) in pick(source, &spec.creation_columns)
            .into_iter()
            .chain(synced)
        {
            create = create.set(column, value);
        }
        create = create.set(&spec.global_id, id.value.clone());
        if let Some(column) = target.created_at {
            create = create.set(column, now);
        }
        if let Some(column) = target.updated_at {
            create = create.set(column, now);
        }
        (update, create)
    }

    // --- Queued syncing

    /// Queue the job that brings one tenant's copy in line (or deletes it).
    async fn queue_job(&self, tenant: &str, id: &GlobalId, delete: bool) -> laravel::Result<()> {
        if !matches!(id.value, Value::Text(Some(_))) {
            return Err(laravel::Error::msg(format!(
                "resource syncing: `{}` is queued, which needs a text global id",
                self.spec.resource
            )));
        }
        SyncResource {
            resource: self.spec.resource.clone(),
            global_id: id.text.clone(),
            tenant: tenant.to_owned(),
            delete,
        }
        .dispatch()
        .await
        .map(|_| ())
    }

    // --- The mapping table -------------------------------------------------------------------

    async fn mapped_tenants(&self, id: &GlobalId) -> laravel::Result<Vec<String>> {
        db::table(MAPPINGS)
            .connection(CENTRAL_CONNECTION)
            .filter(
                col("resource_type").eq(self.spec.resource.clone())
                    & col("resource_global_id").eq(id.text.clone()),
            )
            .order_by("tenant_id")
            .pluck::<String>("tenant_id")
            .await
    }

    /// Record that the tenant holds a copy. Returns whether the mapping is new.
    async fn map(&self, tenant_id: &str, id: &GlobalId) -> laravel::Result<bool> {
        let now = Timestamp::now();
        let inserted = db::table(MAPPINGS)
            .connection(CENTRAL_CONNECTION)
            .insert_or_ignore(
                Values::new()
                    .set("tenant_id", tenant_id.to_owned())
                    .set("resource_type", self.spec.resource.clone())
                    .set("resource_global_id", id.text.clone())
                    .set("created_at", now)
                    .set("updated_at", now),
            )
            .await?;
        Ok(inserted > 0)
    }

    /// Forget one tenant's mapping, or every mapping of the resource when `tenant_id` is `None`.
    async fn unmap(&self, tenant_id: Option<&str>, id: &GlobalId) -> laravel::Result<()> {
        let mut query = db::table(MAPPINGS).connection(CENTRAL_CONNECTION).filter(
            col("resource_type").eq(self.spec.resource.clone())
                & col("resource_global_id").eq(id.text.clone()),
        );
        if let Some(tenant_id) = tenant_id {
            query = query.filter(col("tenant_id").eq(tenant_id.to_owned()));
        }
        query.delete().await?;
        Ok(())
    }
}

/// Update the row with this global id, or insert it when there is none.
async fn upsert(
    table: db::Builder,
    global_id: &str,
    value: Value<'static>,
    update: Values,
    create: Values,
) -> laravel::Result<()> {
    let target = table.filter(col(global_id).eq(value));
    if target.exists().await? {
        target.update(update).await?;
    } else {
        target.insert(create).await?;
    }
    Ok(())
}

/// The named columns of a model, as values.
fn pick<M: Model>(model: &M, names: &[String]) -> Vec<(&'static str, Value<'static>)> {
    names
        .iter()
        .filter_map(|name| M::META.columns.iter().find(|field| field.name == name))
        .map(|field| (field.name, (field.value)(model).into_owned()))
        .collect()
}

fn global_id_of<M: Model>(model: &M, column: &str) -> laravel::Result<GlobalId> {
    let field = M::META
        .columns
        .iter()
        .find(|field| field.name == column)
        .ok_or_else(|| laravel::Error::msg(format!("resource syncing: no column `{column}`")))?;
    let value = (field.value)(model).into_owned();
    let text = match &value {
        Value::Text(Some(text)) => Some(text.to_string()),
        Value::Uuid(Some(uuid)) => Some(uuid.to_string()),
        Value::Ulid(Some(ulid)) => Some(ulid.to_string()),
        Value::SmallInteger(Some(n)) => Some(n.to_string()),
        Value::Integer(Some(n)) => Some(n.to_string()),
        Value::BigInteger(Some(n)) => Some(n.to_string()),
        Value::UnsignedInteger(Some(n)) => Some(n.to_string()),
        _ => None,
    };
    match text.filter(|text| !text.is_empty()) {
        Some(text) => Ok(GlobalId { text, value }),
        None => Err(laravel::Error::msg(format!(
            "resource syncing: `{}.{column}` is empty; set the global id before saving (see `generate_global_id`)",
            M::META.table
        ))),
    }
}

/// A new global id for a resource: from the configured `id_generator`, or a UUIDv7 when none is
/// set. Call it where the model is created, for example in its `creating` hook.
pub fn generate_global_id() -> String {
    laravel::config::config()
        .section::<crate::TenancyConfig>()
        .id_generator
        .generate()
        .unwrap_or_else(|| laravel::str::uuid7().to_string())
}

// ---- the queued half

/// One queued step of a [`ResourceSync::queued`] resource: bring one tenant's copy in line with the
/// central row (read again when the job runs, so a retry never writes stale values), or delete it.
#[derive(Queueable, Serialize, Deserialize)]
pub struct SyncResource {
    pub resource: String,
    pub global_id: String,
    pub tenant: String,
    pub delete: bool,
}

#[job(tries = 3)]
impl SyncResource {
    async fn handle(self) -> laravel::Result<()> {
        // The context of the dispatch carries the tenant that made the change. The step names its
        // own tenant, so it starts from the central context.
        laravel::context::forget(Tenancy::CONTEXT_KEY);
        let runner = RUNNERS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&self.resource)
            .cloned()
            .ok_or_else(|| {
                laravel::Error::msg(format!(
                    "resource syncing: no queued resource `{}` is registered in this process",
                    self.resource
                ))
            })?;
        if self.delete {
            runner.delete_in_tenant(&self.tenant, &self.global_id).await
        } else {
            runner.copy_to_tenant(&self.tenant, &self.global_id).await
        }
    }
}

/// What a worker needs from a resource, without knowing its models.
trait Runner: Send + Sync + 'static {
    fn copy_to_tenant<'a>(
        &'a self,
        tenant: &'a str,
        global_id: &'a str,
    ) -> futures_util::future::BoxFuture<'a, laravel::Result<()>>;

    fn delete_in_tenant<'a>(
        &'a self,
        tenant: &'a str,
        global_id: &'a str,
    ) -> futures_util::future::BoxFuture<'a, laravel::Result<()>>;
}

impl<C: Model, T: Model> Runner for ResourceSync<C, T> {
    fn copy_to_tenant<'a>(
        &'a self,
        tenant: &'a str,
        global_id: &'a str,
    ) -> futures_util::future::BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            let spec = &self.spec;
            let central: Option<C> = db::table(spec.central.table)
                .connection(CENTRAL_CONNECTION)
                .filter(col(spec.global_id.as_str()).eq(global_id.to_owned()))
                .first()
                .await?;
            // Deleted since the job was queued: there is nothing to copy.
            let Some(central) = central else {
                return Ok(());
            };
            let id = global_id_of(&central, &spec.global_id)?;
            self.write_in_tenant(tenant, &id, &central, &spec.tenant_defaults)
                .await
        })
    }

    fn delete_in_tenant<'a>(
        &'a self,
        tenant: &'a str,
        global_id: &'a str,
    ) -> futures_util::future::BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            let id = GlobalId {
                text: global_id.to_owned(),
                value: Value::Text(Some(std::borrow::Cow::Owned(global_id.to_owned()))),
            };
            ResourceSync::delete_in_tenant(self, tenant, &id).await?;
            self.unmap(Some(tenant), &id).await
        })
    }
}

/// The queued resources of this process, by name.
static RUNNERS: std::sync::LazyLock<
    std::sync::RwLock<std::collections::HashMap<String, Arc<dyn Runner>>>,
> = std::sync::LazyLock::new(Default::default);
