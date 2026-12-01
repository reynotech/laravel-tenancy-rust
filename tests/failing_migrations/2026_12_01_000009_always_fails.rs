use laravel::db::AnyTransaction;

pub async fn migrate(_tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    Err(laravel::Error::msg("tenant migration failed on purpose"))
}
