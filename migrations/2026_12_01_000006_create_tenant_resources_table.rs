use laravel::db::AnyTransaction;

/// Which tenants hold a copy of which central resource (resource syncing).
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenant_resources", |table| {
            table.id();
            table.string("tenant_id");
            // The kind of resource, such as `member`.
            table.string("resource_type");
            // Its global id: the same value in the central row and in every tenant copy.
            table.string("resource_global_id");
            table.timestamps();
            // Named by hand: the generated name is longer than MySQL's 64 characters.
            table
                .unique(["tenant_id", "resource_type", "resource_global_id"])
                .name("tenant_resources_unique");
            table
                .index(["resource_type", "resource_global_id"])
                .name("tenant_resources_lookup");
        })
        .await
}
