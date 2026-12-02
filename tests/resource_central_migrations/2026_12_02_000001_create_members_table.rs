use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("members", |table| {
            table.id();
            table.string("global_id").unique();
            table.string("name");
            table.string("email");
            table.string("password");
            // Not synced. Present only so a tenant model saved centrally has a table to hit.
            table.string("role").nullable();
            // Soft deletes are a plain synced column.
            table.timestamp("deleted_at").nullable();
            table.timestamps();
        })
        .await
}
