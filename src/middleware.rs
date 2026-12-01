use crate::config::TenancyConfig;
use crate::{resolvers, tenancy::Tenancy};
use laravel::http::{Next, Request, Response, middleware};

/// Initialize tenancy from the request host (`InitializeTenancyByDomain`).
/// Attach to the routes that belong to tenants: `route.middleware(initialize_by_domain)`.
#[middleware]
pub async fn initialize_by_domain(request: Request, next: Next) -> laravel::Result<Response> {
    let host = request.host().to_owned();
    match resolvers::by_domain(&host).await? {
        Some(tenant) => Tenancy::run(&tenant, next.run(request)).await,
        None => Err(laravel::abort(404)),
    }
}

/// Initialize tenancy from `{tenant}.central-domain` (`InitializeTenancyBySubdomain`).
#[middleware]
pub async fn initialize_by_subdomain(request: Request, next: Next) -> laravel::Result<Response> {
    let host = request.host().to_owned();
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    match resolvers::by_subdomain(&host, &config).await? {
        Some(tenant) => Tenancy::run(&tenant, next.run(request)).await,
        None => Err(laravel::abort(404)),
    }
}

/// 404 on central domains (`PreventAccessFromCentralDomains`) for tenant-only routes.
#[middleware]
pub async fn prevent_access_from_central_domains(
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    if resolvers::is_central(&request.host(), &config) {
        return Err(laravel::abort(404));
    }
    Ok(next.run(request).await)
}
