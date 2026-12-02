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

impl Tenancy {
    /// The path that serves one of the tenant's files through [`tenant_asset`]
    /// (`<asset_url_prefix>/<path>`), the `tenant_asset()` / `ViteBundler` helper of PHP: use it
    /// where a page links a tenant's logo, stylesheet or build output. Each segment is
    /// percent-encoded. A path that `tenant_asset` would refuse (empty, `.` or `..` segments, hidden
    /// files, backslashes) is refused here too, so a link never points at nothing by accident.
    pub fn asset_path(path: &str) -> laravel::Result<String> {
        let bad = |path: &str| -> laravel::Error {
            Error::InvalidAssetPath(path.chars().take(80).collect()).into()
        };
        let trimmed = path.trim_start_matches('/');
        let segments: Vec<&str> = trimmed.split('/').collect();
        let refused = trimmed.is_empty()
            || trimmed.contains(['\\', '\0'])
            || segments
                .iter()
                .any(|segment| segment.is_empty() || segment.starts_with('.'));
        if refused {
            return Err(bad(path));
        }
        let prefix = laravel::config::config()
            .section::<TenancyConfig>()
            .asset_url_prefix
            .trim_end_matches('/')
            .to_owned();
        let encoded: Vec<String> = segments.iter().map(|segment| encode(segment)).collect();
        Ok(format!("{prefix}/{}", encoded.join("/")))
    }

    /// [`asset_path`](Self::asset_path) as a full URL, on the host of the current request.
    pub fn asset_url(path: &str) -> laravel::Result<String> {
        Ok(laravel::url::to(&Self::asset_path(path)?))
    }
}

/// Percent-encode everything but the unreserved characters of RFC 3986.
fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::encode;

    #[test]
    fn only_unreserved_characters_stay_as_they_are() {
        assert_eq!(encode("app.css"), "app.css");
        assert_eq!(encode("a b"), "a%20b");
        assert_eq!(encode("é"), "%C3%A9");
        assert_eq!(encode("a?b#c%d"), "a%3Fb%23c%25d");
        assert_eq!(encode("x-y_z~1"), "x-y_z~1");
    }
}
