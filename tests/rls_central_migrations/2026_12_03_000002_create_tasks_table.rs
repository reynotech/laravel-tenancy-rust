use laravel::db::AnyTransaction;

/// One step from the tenant column: `tasks.project_id -> projects`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tasks", |table| {
            table.id();
            table.foreign_id("project_id").constrained();
            table.string("title");
        })
        .await
}
