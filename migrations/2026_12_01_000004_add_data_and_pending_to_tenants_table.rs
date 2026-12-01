use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("tenants", |table| {
            // Free-form attributes of the tenant (`HasDataColumn` in PHP): a JSON object.
            table.json("data").nullable();
            // Set while a tenant is in the pending pool, cleared when it is pulled.
            table.timestamp("pending_since").nullable();
        })
        .await
}
