//! `QueueTenancyBootstrapper`. Laravel Rust already copies context values into the job when it
//! is dispatched, so the tenant id arrives for free; this middleware turns it back into a scope.
//! Assign it explicitly: `fn middleware(&self) -> impl IntoMiddleware { tenant_scoped }`.

use crate::tenancy::Tenancy;
use laravel::queue::{Next, middleware};

#[middleware]
pub async fn tenant_scoped(next: Next) -> laravel::Result<()> {
    Tenancy::resume(next.run()).await?
}
