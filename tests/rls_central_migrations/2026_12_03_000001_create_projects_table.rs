use laravel::db::AnyTransaction;

/// A tenant table with the tenant column itself.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("projects", |table| {
            table.id();
            table.string("tenant_id");
            table.string("name");
        })
        .await
}
