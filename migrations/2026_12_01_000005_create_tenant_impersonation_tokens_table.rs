use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenant_impersonation_tokens", |table| {
            table.id();
            // SHA-256 of the token: the token itself is never stored.
            table.string("token_hash").unique();
            table.string("tenant_id");
            table.string("user_id");
            table.string("auth_guard").nullable();
            table.string("redirect_url");
            table.timestamps();
            table.index(["tenant_id"]);
        })
        .await
}
