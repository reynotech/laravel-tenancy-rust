//! Tenant resolvers: from a host, a route parameter or a request header to a tenant id.
//!
//! Every resolver returns the id of a tenant that exists, or a typed identification error
//! (`Error::is_identification_failure`). They return ids, not models, so a cached resolution
//! needs no database query at all (`CachedTenantResolver` in PHP).

use crate::Error;
use crate::config::TenancyConfig;
use crate::models::{Domain, Tenant};
use crate::tenancy::Tenancy;
use laravel::cache::Repository;
use std::future::Future;
use std::time::Duration;

/// Lowercase, trim and drop a trailing dot (`Acme.Test.` -> `acme.test`). Hostnames are
/// case-insensitive, so this is the one form that is stored and looked up.
/// Fails on an empty result: a domain row without a name can never match a host.
pub fn normalize_domain(domain: &str) -> laravel::Result<String> {
    let normalized = normalize_host(domain);
    if normalized.is_empty() {
        return Err(Error::EmptyDomain.into());
    }
    Ok(normalized)
}

fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn config() -> TenancyConfig {
    laravel::config::config().section::<TenancyConfig>().clone()
}

pub fn is_central(host: &str, config: &TenancyConfig) -> bool {
    let host = normalize_host(host);
    config
        .central_domains
        .iter()
        .any(|d| normalize_host(d) == host)
}

/// The central domain `host` is a subdomain of, if any.
fn central_parent(host: &str, config: &TenancyConfig) -> Option<String> {
    let host = normalize_host(host);
    config
        .central_domains
        .iter()
        .map(|d| normalize_host(d))
        .find(|d| host.ends_with(&format!(".{d}")))
}

/// Whether `host` is `<something>.<central domain>`.
pub fn is_subdomain(host: &str, config: &TenancyConfig) -> bool {
    central_parent(host, config).is_some()
}

// ---- cache

const GENERATION: &str = "tenancy:resolver:generation";

fn repository(config: &TenancyConfig) -> laravel::Result<Option<Repository>> {
    config
        .resolver_cache_store
        .as_deref()
        .map(laravel::cache::store)
        .transpose()
}

/// Return the cached answer for `(kind, key)`, or run `load` and remember a hit. Misses are
/// never cached, so a tenant created a moment later is found at once.
///
/// Entries live under a generation number, so forgetting everything is one counter increment.
async fn cached<F>(kind: &str, key: &str, load: F) -> laravel::Result<Option<String>>
where
    F: Future<Output = laravel::Result<Option<String>>>,
{
    let config = config();
    let Some(cache) = repository(&config)? else {
        return load.await;
    };
    let generation = cache.get::<i64>(GENERATION).await?.unwrap_or(0);
    let entry = format!("tenancy:resolver:{generation}:{kind}:{key}");
    if let Some(hit) = cache.get::<String>(&entry).await? {
        return Ok(Some(hit));
    }
    let found = load.await?;
    if let Some(id) = &found {
        cache
            .put(&entry, id.clone(), config.resolver_cache_ttl)
            .await?;
    }
    Ok(found)
}

/// Drop every cached resolution. The package calls this when a domain or a tenant changes
/// through its models; call it yourself after bulk writes that skip model events.
pub async fn forget_cached() -> laravel::Result<()> {
    let config = config();
    if let Some(cache) = repository(&config)? {
        cache
            .increment_or_add(GENERATION, 1, Duration::from_secs(365 * 24 * 3600))
            .await?;
    }
    Ok(())
}

// ---- resolvers

/// The tenant that owns the domain `host`.
pub async fn by_domain(host: &str) -> laravel::Result<String> {
    let host = normalize_host(host);
    if host.is_empty() {
        return Err(Error::TenantNotFoundOnDomain(host).into());
    }
    let lookup = host.clone();
    cached("domain", &host, async move {
        Tenancy::central(async {
            let Some(domain) = Domain::query()
                .filter(Domain::domain.eq(lookup))
                .first()
                .await?
            else {
                return Ok(None);
            };
            // A tenant whose database is still being made has its domains already. An error is
            // not cached, so the domain starts working as soon as the job is done.
            let tenant = Tenant::query()
                .filter(Tenant::id.eq(domain.tenant_id.clone()))
                .first()
                .await?;
            match tenant {
                Some(tenant) if tenant.is_provisioning() => {
                    Err(Error::TenantIsProvisioning(tenant.id).into())
                }
                Some(tenant) if tenant.is_deleting() => {
                    Err(Error::TenantIsDeleting(tenant.id).into())
                }
                _ => Ok(Some(domain.tenant_id)),
            }
        })
        .await
    })
    .await?
    .ok_or_else(|| Error::TenantNotFoundOnDomain(host).into())
}

/// `acme.example.com` with central domain `example.com`: the tenant whose domain row is `acme`.
pub async fn by_subdomain(host: &str, config: &TenancyConfig) -> laravel::Result<String> {
    let host = normalize_host(host);
    let Some(central) = central_parent(&host, config) else {
        return Err(Error::NotASubdomain(host).into());
    };
    let sub = host.trim_end_matches(&format!(".{central}")).to_owned();
    by_domain(&sub).await
}

/// A subdomain of a central domain is resolved as a subdomain, anything else as a domain.
pub async fn by_domain_or_subdomain(host: &str, config: &TenancyConfig) -> laravel::Result<String> {
    if is_subdomain(host, config) {
        by_subdomain(host, config).await
    } else {
        by_domain(host).await
    }
}

/// The tenant whose id is `id`. An id that could not be a tenant's is simply not found.
pub async fn by_tenant_id(id: &str) -> laravel::Result<String> {
    let safe = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !safe {
        return Err(Error::TenantNotFound(id.chars().take(64).collect()).into());
    }
    let lookup = id.to_owned();
    cached("tenant", id, async move {
        Tenancy::central(async {
            match Tenant::query()
                .filter(Tenant::id.eq(lookup))
                .first()
                .await?
            {
                Some(tenant) if tenant.is_pending() => {
                    Err(Error::TenantIsPending(tenant.id).into())
                }
                Some(tenant) if tenant.is_provisioning() => {
                    Err(Error::TenantIsProvisioning(tenant.id).into())
                }
                Some(tenant) if tenant.is_deleting() => {
                    Err(Error::TenantIsDeleting(tenant.id).into())
                }
                Some(tenant) => Ok(Some(tenant.id)),
                None => Ok(None),
            }
        })
        .await
    })
    .await?
    .ok_or_else(|| Error::TenantNotFound(id.to_owned()).into())
}

/// The host of an `Origin` header value (`https://Acme.test:8443` -> `acme.test`).
pub fn origin_host(origin: &str) -> Option<String> {
    let rest = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.split(':').next()?,
    };
    let host = normalize_host(host);
    (!host.is_empty()).then_some(host)
}
