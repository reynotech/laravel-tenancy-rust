use laravel::db::AnyTransaction;

/// A table with no path to a tenant: the role must not get it.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("plain_notes", |table| {
            table.id();
            table.string("body");
        })
        .await
}
