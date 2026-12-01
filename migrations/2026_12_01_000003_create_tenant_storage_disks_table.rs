use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenant_storage_disks", |table| {
            table.id();
            table.string("tenant_id");
            table.string("label");
            // `managed`, `local` or `s3`.
            table.string("driver");
            // Encrypted JSON: the credentials and paths that belong to the tenant.
            table.text("settings");
            table.string("path_prefix");
            table.string("purpose");
            table.boolean("is_default");
            table.timestamp("verified_at").nullable();
            table.timestamps();
            table.index(["tenant_id", "purpose"]);
        })
        .await
}
