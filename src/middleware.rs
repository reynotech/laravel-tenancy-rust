//! Identification middleware: each one resolves the tenant from the request and runs the rest of
//! the request inside its scope. Attach the one that fits to the routes that belong to tenants.

use crate::config::TenancyConfig;
use crate::tenancy::Tenancy;
use crate::{Error, resolvers};
use laravel::http::{Next, Request, Response, middleware};
use laravel::routing::Params;
use laravel::time::ToSpan;
use std::collections::HashMap;

fn config() -> TenancyConfig {
    laravel::config::config().section::<TenancyConfig>().clone()
}

/// A query parameter, undecoded. Tenant ids only hold `[A-Za-z0-9_-]`, so a percent-encoded value
/// cannot be one and is not found.
fn query_parameter(request: &Request, name: &str) -> Option<String> {
    request
        .uri()
        .query()?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
}

/// Run the request for the tenant, or fail the way the application chose.
async fn identify(
    request: Request,
    next: Next,
    resolved: laravel::Result<String>,
) -> laravel::Result<Response> {
    match resolved {
        Ok(tenant_id) => Tenancy::run_for(&tenant_id, next.run(request)).await,
        Err(error) => {
            let is_identification = error
                .downcast_ref::<Error>()
                .is_some_and(Error::is_identification_failure);
            match config().on_identification_failure {
                Some(on_failure) if is_identification => on_failure(&request, error),
                _ => Err(error),
            }
        }
    }
}

/// `InitializeTenancyByDomain`: the request host is a tenant's domain.
#[middleware]
pub async fn initialize_by_domain(request: Request, next: Next) -> laravel::Result<Response> {
    let resolved = resolvers::by_domain(&request.host()).await;
    identify(request, next, resolved).await
}

/// `InitializeTenancyBySubdomain`: the request host is `<tenant>.<central domain>`.
#[middleware]
pub async fn initialize_by_subdomain(request: Request, next: Next) -> laravel::Result<Response> {
    let resolved = resolvers::by_subdomain(&request.host(), &config()).await;
    identify(request, next, resolved).await
}

/// `InitializeTenancyByDomainOrSubdomain`: a subdomain of a central domain is resolved as a
/// subdomain, any other host as a domain.
#[middleware]
pub async fn initialize_by_domain_or_subdomain(
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let resolved = resolvers::by_domain_or_subdomain(&request.host(), &config()).await;
    identify(request, next, resolved).await
}

/// `InitializeTenancyByPath`: the tenant id is the route parameter named by
/// `TenancyConfig::path_parameter` (`tenant`), as in `/{tenant}/dashboard`.
///
/// Handlers behind it still receive that parameter; read parameters by name (a struct or a map)
/// rather than as a positional tuple, so the extra segment does not get in the way.
#[middleware]
pub async fn initialize_by_path(
    params: Params<HashMap<String, String>>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let name = config().path_parameter;
    let resolved = match params.0.get(&name) {
        Some(id) => resolvers::by_tenant_id(id).await,
        None => Err(Error::RouteIsMissingTenantParameter(name).into()),
    };
    identify(request, next, resolved).await
}

/// `InitializeTenancyByRequestData`: the tenant id comes in a header (`X-Tenant`) or a query
/// parameter (`tenant`), as configured in `TenancyConfig`.
#[middleware]
pub async fn initialize_by_request_data(request: Request, next: Next) -> laravel::Result<Response> {
    let config = config();
    let id = config
        .request_data_header
        .as_deref()
        .and_then(|name| request.header(name))
        .map(str::to_owned)
        .or_else(|| {
            config
                .request_data_query
                .as_deref()
                .and_then(|name| query_parameter(&request, name))
        })
        .filter(|id| !id.is_empty());
    let resolved = match id {
        Some(id) => resolvers::by_tenant_id(&id).await,
        None => Err(Error::MissingTenantIdentifier.into()),
    };
    identify(request, next, resolved).await
}

/// `InitializeTenancyByOriginHeader`: the host of the `Origin` header is the tenant's domain or
/// subdomain. For API requests made by a tenant's own front end.
#[middleware]
pub async fn initialize_by_origin_header(
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let config = config();
    let resolved = match request.header("origin").and_then(resolvers::origin_host) {
        Some(host) => resolvers::by_domain_or_subdomain(&host, &config).await,
        None => Err(Error::MissingTenantIdentifier.into()),
    };
    identify(request, next, resolved).await
}

/// 404 on central domains (`PreventAccessFromUnwantedDomains`, tenant routes).
#[middleware]
pub async fn prevent_access_from_central_domains(
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let host = request.host();
    if resolvers::is_central(&host, &config()) {
        return Err(Error::CentralDomain(host).into());
    }
    Ok(next.run(request).await)
}

/// `RouteMode::Universal`: a route that serves both the central application and the tenants. On a
/// central domain the request runs with no tenant; on a tenant's domain (or a subdomain of a central
/// domain that is a tenant's) it runs inside that tenant; any other host is refused like
/// `initialize_by_domain_or_subdomain` refuses it, so a universal route is never reachable on a host
/// that belongs to nobody. Check `Tenancy::initialized()` in the handler to tell the two apart.
#[middleware]
pub async fn initialize_universal(request: Request, next: Next) -> laravel::Result<Response> {
    let host = request.host();
    if resolvers::is_central(&host, &config()) {
        return Ok(next.run(request).await);
    }
    let resolved = resolvers::by_domain_or_subdomain(&host, &config()).await;
    identify(request, next, resolved).await
}

/// 404 on any host that is not a central domain (`PreventAccessFromUnwantedDomains`, central
/// routes): keeps the central application off tenants' domains.
#[middleware]
pub async fn prevent_access_from_tenant_domains(
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let host = request.host();
    if !resolvers::is_central(&host, &config()) {
        return Err(Error::NotACentralDomain(host).into());
    }
    Ok(next.run(request).await)
}

/// The cookie that lets a visitor through a maintenance 503 (see `Tenants::down_with_secret`).
pub const MAINTENANCE_BYPASS_COOKIE: &str = "tenancy_maintenance_bypass";

/// The query parameter that carries the secret: `?tenancy_bypass=<secret>`.
pub const MAINTENANCE_BYPASS_PARAMETER: &str = "tenancy_bypass";

/// Whether two hashes are equal, without stopping at the first difference.
fn same_hash(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// `CheckTenantForMaintenanceMode`: answer 503 while the tenant is down (`Tenants::down`), with a
/// `Retry-After` header when `down` was given a number of seconds. The body is plain text. A tenant
/// put down with a secret (`Tenants::down_with_secret`) can be reached by visiting any of its pages with `?tenancy_bypass=<secret>`: that
/// sets a cookie and redirects to the same path, and the cookie bypasses the 503. Attach it inside an
/// identification middleware, so the tenant is known.
#[middleware]
pub async fn check_tenant_for_maintenance_mode(
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    if let Some(tenant) = Tenancy::tenant().await?
        && let Some(mode) = tenant
            .data
            .as_ref()
            .and_then(|data| data.0.get(crate::tenants::MAINTENANCE_KEY))
            .filter(|mode| !mode.is_null())
    {
        if let Some(hash) = mode.get("secret_hash").and_then(serde_json::Value::as_str) {
            if request
                .cookie(MAINTENANCE_BYPASS_COOKIE)
                .is_some_and(|value| same_hash(&value, hash))
            {
                return Ok(next.run(request).await);
            }
            if let Some(secret) = query_parameter(&request, MAINTENANCE_BYPASS_PARAMETER)
                && same_hash(&crate::tenants::maintenance_secret_hash(&secret), hash)
            {
                let cookie = laravel::cookie::Cookie::new(MAINTENANCE_BYPASS_COOKIE, hash)
                    .path("/")
                    .max_age(12.hours());
                // Back to the same page without the secret in the address bar.
                return Ok(Response::new(
                    laravel::http::Redirect::to(request.path()).with_cookie(cookie),
                ));
            }
        }
        let retry_after = mode.get("retry_after").and_then(serde_json::Value::as_u64);
        let mut response =
            Response::new(Error::TenantInMaintenance(tenant.id).to_string()).with_status(503);
        if let Some(seconds) = retry_after {
            response = response.with_header("retry-after", seconds.to_string());
        }
        return Ok(response);
    }
    Ok(next.run(request).await)
}

/// The path the framework mounts `routing.channels(..)` on.
const BROADCAST_AUTH_PATH: &str = "/broadcasting/auth";

/// Scope the framework's channel authorization endpoint to the tenant whose host the request came
/// to. The endpoint is mounted outside any identification middleware, so without this a channel
/// handler cannot tell which tenant is subscribing. The provider appends it to the `web` group
/// (`identify_broadcast_auth`), and it only acts on `POST /broadcasting/auth`. A host that is no
/// tenant's, such as a central domain, passes through with no tenant: tenant channels are then
/// refused by `Tenancy::is`, never opened.
#[middleware]
pub async fn identify_broadcast_auth(request: Request, next: Next) -> laravel::Result<Response> {
    if request.path() != BROADCAST_AUTH_PATH {
        return Ok(next.run(request).await);
    }
    match resolvers::by_domain_or_subdomain(&request.host(), &config()).await {
        Ok(tenant_id) => Tenancy::run_for(&tenant_id, next.run(request)).await,
        Err(error)
            if error
                .downcast_ref::<Error>()
                .is_some_and(Error::is_identification_failure) =>
        {
            Ok(next.run(request).await)
        }
        Err(error) => Err(error),
    }
}

/// The session key that records which tenant a session belongs to.
pub const SESSION_KEY: &str = "tenancy_tenant_id";

/// `ScopeSessions`: tie a session to the first tenant that uses it, and refuse it (403) on any
/// other. Without this, a session cookie that reaches another tenant (for example through a
/// cookie domain shared across subdomains) would be accepted there. Attach it inside an
/// identification middleware, on routes in the `web` group; routes without a session, and the
/// central context, pass through.
#[middleware]
pub async fn scope_sessions(request: Request, next: Next) -> laravel::Result<Response> {
    if let (Some(tenant), Ok(session)) = (Tenancy::tenant_id(), request.session()) {
        match session.get::<String>(SESSION_KEY) {
            None => session.put(SESSION_KEY, &tenant),
            Some(owner) if owner == tenant => {}
            Some(_) => return Err(Error::SessionBelongsToAnotherTenant.into()),
        }
    }
    Ok(next.run(request).await)
}

/// A function that finds the tenant id of a request (`TenantResolver` in PHP). Return a typed
/// identification error (`Error::TenantNotFound(..)`, `Error::MissingTenantIdentifier`) when the
/// request names no tenant, and `resolvers::by_tenant_id` to check that the id exists.
pub type TenantResolver = for<'a> fn(
    &'a Request,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = laravel::Result<String>> + Send + 'a>,
>;

/// Identify the tenant with your own resolver: `route.middleware(initialize_using(by_api_key))`.
#[middleware]
pub async fn initialize_using(
    request: Request,
    next: Next,
    resolver: TenantResolver,
) -> laravel::Result<Response> {
    let resolved = resolver(&request).await;
    identify(request, next, resolved).await
}
