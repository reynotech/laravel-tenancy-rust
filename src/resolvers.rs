//! Tenant resolvers. PHP caches these with a `CachedTenantResolver`; add that once the cache
//! store can be scoped (see the port notes in README).

use crate::config::TenancyConfig;
use crate::models::{Domain, Tenant};
use crate::tenancy::Tenancy;

/// Lowercase, trim and drop a trailing dot (`Acme.Test.` -> `acme.test`). Hostnames are
/// case-insensitive, so this is the one form that is stored and looked up.
/// Fails on an empty result: a domain row without a name can never match a host.
pub fn normalize_domain(domain: &str) -> laravel::Result<String> {
    let normalized = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(crate::Error::EmptyDomain.into());
    }
    Ok(normalized)
}

fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

pub fn is_central(host: &str, config: &TenancyConfig) -> bool {
    let host = normalize_host(host);
    config
        .central_domains
        .iter()
        .any(|d| normalize_host(d) == host)
}

/// `acme.example.com` -> the tenant owning the domain `acme.example.com`.
pub async fn by_domain(host: &str) -> laravel::Result<Option<Tenant>> {
    let host = normalize_host(host);
    if host.is_empty() {
        return Ok(None);
    }
    Tenancy::central(async {
        let Some(domain) = Domain::query()
            .filter(Domain::domain.eq(host.to_owned()))
            .first()
            .await?
        else {
            return Ok(None);
        };
        Tenant::query()
            .filter(Tenant::id.eq(domain.tenant_id))
            .first()
            .await
    })
    .await
}

/// `acme.example.com` with central domain `example.com` -> the domain row `acme`.
pub async fn by_subdomain(host: &str, config: &TenancyConfig) -> laravel::Result<Option<Tenant>> {
    let Some(central) = config
        .central_domains
        .iter()
        .find(|d| host.ends_with(&format!(".{d}")))
    else {
        return Ok(None);
    };
    let sub = host.trim_end_matches(&format!(".{central}")).to_owned();
    by_domain(&sub).await
}
