//! Send a visitor from one of your domains to another (`CrossDomainRedirect` in PHP): from the
//! central app to a tenant's site, or the other way. The target domain has to be a central domain
//! or a registered tenant domain, and the path has to be local, so these helpers cannot be
//! turned into an open redirect.

use crate::impersonation::assert_local_path;
use crate::{Error, resolvers};
use laravel::http::{Redirect, Request};

/// `https://<domain><path>`, with the scheme and port of the current request.
pub async fn url_on_domain(request: &Request, domain: &str, path: &str) -> laravel::Result<String> {
    assert_local_path(path)?;
    let domain = resolvers::normalize_domain(domain)?;
    let config = laravel::config::config()
        .section::<crate::TenancyConfig>()
        .clone();
    if !resolvers::is_central(&domain, &config) {
        resolvers::by_domain(&domain)
            .await
            .map_err(|_| laravel::Error::from(Error::TenantNotFoundOnDomain(domain.clone())))?;
    }
    let origin = request.origin();
    let (scheme, authority) = origin
        .split_once("://")
        .unwrap_or(("http", origin.as_str()));
    let port = authority
        .rsplit_once(':')
        .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()));
    let host = match port {
        Some((_, port)) => format!("{domain}:{port}"),
        None => domain,
    };
    Ok(format!("{scheme}://{host}{path}"))
}

/// A redirect to `path` on another of your domains.
pub async fn redirect_to_domain(
    request: &Request,
    domain: &str,
    path: &str,
) -> laravel::Result<Redirect> {
    Ok(Redirect::to(url_on_domain(request, domain, path).await?))
}
