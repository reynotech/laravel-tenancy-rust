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

/// Delete a tenant that `Tenants::delete_queued` hid. It is safe to run again: every step of the
/// delete skips what is already gone.
#[derive(Queueable, Serialize, Deserialize)]
pub struct DeprovisionTenant {
    pub tenant_id: String,
}

#[job(tries = 3)]
impl DeprovisionTenant {
    async fn handle(self) -> laravel::Result<()> {
        let Some(tenant) = Tenants::find(&self.tenant_id).await? else {
            return Ok(());
        };
        if !tenant.is_deleting() {
            // Someone took the mark off: the deletion was cancelled.
            return Ok(());
        }
        Tenants::delete(&self.tenant_id).await
    }

    async fn failed(
        self,
        error: &laravel::Error,
        _attempt: &laravel::queue::Attempt,
    ) -> laravel::Result<()> {
        laravel::event::dispatch(crate::TenantDeletionFailed {
            tenant_id: self.tenant_id,
            message: error.to_string(),
        })
        .await
    }
}
