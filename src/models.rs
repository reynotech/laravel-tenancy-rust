use laravel::db::Json;
use laravel::model::{Changes, Draft, Hooks, model};
use laravel::time::Timestamp;

/// A tenant. The id is a string (`acme`, a UUID...), like the PHP package's default.
#[model(table = "tenants", connection = "central")]
pub struct Tenant {
    #[key]
    pub id: String,
    /// Free-form attributes, a JSON object. Read them with [`Tenant::get`].
    pub data: Option<Json<serde_json::Value>>,
    /// Set while the tenant waits in the pending pool.
    pub pending_since: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Tenant {
    /// A value from the tenant's `data`, if it is there and has the shape asked for.
    pub fn get<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        let value = self.data.as_ref()?.0.get(key)?.clone();
        serde_json::from_value(value).ok()
    }

    /// The name of the database this tenant lives in: its own (`NewTenant::database_name`) or the
    /// prefix + id + suffix default (`HasDatabase::database()->getName()` in PHP). With row-level
    /// security there is no database of its own, and this is only the name it would have had.
    pub fn database_name(&self) -> String {
        self.get::<String>(crate::tenants::DATABASE_NAME_KEY)
            .unwrap_or_else(|| {
                laravel::config::config()
                    .section::<crate::TenancyConfig>()
                    .database_name(&self.id)
            })
    }

    /// Whether the tenant's database is still being made by a queued job (`NewTenant::queued`).
    pub fn is_provisioning(&self) -> bool {
        self.data
            .as_ref()
            .and_then(|data| data.0.get(crate::tenants::PROVISIONING_KEY))
            .is_some_and(|value| !value.is_null())
    }

    /// Whether a queued deletion (`Tenants::delete_queued`) has hidden the tenant.
    pub fn is_deleting(&self) -> bool {
        self.data
            .as_ref()
            .and_then(|data| data.0.get(crate::tenants::DELETING_KEY))
            .is_some_and(|value| !value.is_null())
    }

    /// Whether the tenant is still in the pending pool.
    pub fn is_pending(&self) -> bool {
        self.pending_since.is_some()
    }
}

/// A domain (or subdomain) that resolves to one tenant.
#[model(table = "domains", connection = "central", hooks)]
pub struct Domain {
    pub id: i64,
    pub domain: String,
    pub tenant_id: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Domains are compared case-insensitively and without a trailing dot, so they are stored that
/// way (`ConvertsDomainsToLowercase` in PHP). Runs for `create!` and `update!`; bulk
/// `insert`/query updates skip model hooks, so normalise with [`normalize_domain`] there.
impl Hooks for Domain {
    async fn creating(domain: &mut Draft<Self>) -> laravel::Result<()> {
        if let Some(name) = domain.get(Domain::domain).cloned() {
            let name = crate::resolvers::normalize_domain(&name)?;
            let taken = Domain::query()
                .filter(Domain::domain.eq(name.clone()))
                .first()
                .await?
                .is_some();
            if taken {
                return Err(crate::Error::DomainOccupied(name).into());
            }
            domain.set(Domain::domain, name);
        }
        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if changes.has(Domain::domain) {
            self.domain = crate::resolvers::normalize_domain(&self.domain)?;
            let taken = Domain::query()
                .filter(Domain::domain.eq(self.domain.clone()) & Domain::id.ne(self.id))
                .first()
                .await?
                .is_some();
            if taken {
                return Err(crate::Error::DomainOccupied(self.domain.clone()).into());
            }
        }
        Ok(())
    }
}
