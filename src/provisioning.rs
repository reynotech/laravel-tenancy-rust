//! The queued half of tenant creation (`NewTenant::queued`): one job that makes the database, runs
//! the migrations and the seeder, and then lets the tenant be served.

use crate::tenants::Tenants;
use laravel::queue::{Queueable, job};
use serde::{Deserialize, Serialize};

/// Provision a tenant that `Tenants::create_with` wrote with `NewTenant::queued`. It runs once:
/// the steps are not safe to repeat half-done, so a failure deletes the tenant instead of retrying.
#[derive(Queueable, Serialize, Deserialize)]
pub struct ProvisionTenant {
    pub tenant_id: String,
}

#[job(tries = 1)]
impl ProvisionTenant {
    async fn handle(self) -> laravel::Result<()> {
        Tenants::finish_provisioning(&self.tenant_id).await
    }
}
