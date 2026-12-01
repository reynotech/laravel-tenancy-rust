//! Serve a tenant's files over HTTP (`TenantAssetController` / `tenant_asset()` in PHP).
//!
//! Put the route behind an identification middleware, so the tenant is known:
//!
//! ```ignore
//! route.middleware(initialize_by_domain).group(|route| {
//!     route.get("/tenancy/assets/{*path}", tenant_asset);
//! });
//! ```
//!
//! It reads from the disk the tenant configured for `TenancyConfig::asset_purpose` (`public` by
//! default), so a tenant with its own S3 bucket serves from it. A tenant can only ever reach its
//! own files: the path is confined like every other `TenantDisk` call, and hidden files and
//! directories (anything with a segment that starts with a dot) are never served.

use crate::{Error, Tenancy, TenancyConfig, TenantDisk};
use laravel::routing::Params;
use laravel::storage::FileResponse;
use std::collections::HashMap;

pub async fn tenant_asset(
    Params(params): Params<HashMap<String, String>>,
) -> laravel::Result<FileResponse> {
    let path = params.get("path").map(String::as_str).unwrap_or_default();
    let hidden = path.split('/').any(|segment| segment.starts_with('.'));
    if path.is_empty() || hidden || Tenancy::tenant_id().is_none() {
        return Err(Error::AssetNotFound(path.chars().take(80).collect()).into());
    }
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    let disk = TenantDisk::for_purpose(config.asset_purpose);
    match disk.response(path).await {
        Ok(response) => Ok(response),
        // A missing file, a directory, or a path that could not name one: all the same to the caller.
        Err(error) if error.is::<laravel::storage::NotFound>() => {
            Err(Error::AssetNotFound(path.chars().take(80).collect()).into())
        }
        Err(error) => Err(error),
    }
}
