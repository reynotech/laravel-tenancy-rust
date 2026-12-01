use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenants", |table| {
            table.string("id").primary();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("domains", |table| {
            table.id();
            table.string("domain").unique();
            table.string("tenant_id");
            table.timestamps();
            table.index(["tenant_id"]);
        })
        .await
}
