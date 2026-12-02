use laravel::db::AnyTransaction;

/// Two steps from the tenant column: `comments.task_id -> tasks -> projects`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("comments", |table| {
            table.id();
            table.foreign_id("task_id").constrained();
            table.string("body");
        })
        .await
}
