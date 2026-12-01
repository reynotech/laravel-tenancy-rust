//! Log in as a tenant's user from the central application (`UserImpersonation` in PHP).
//!
//! The central app makes a one-time token for a tenant's user, and sends the admin to
//! `https://<tenant domain>/impersonate/<token>`. There, a handler of yours consumes the token and
//! logs the user in. The package owns the part that must not go wrong (a token that is random,
//! stored only as a hash, bound to one tenant, short-lived and usable once); logging in stays with
//! the application, because only it knows its user model:
//!
//! ```ignore
//! pub async fn impersonate(auth: Auth<User>, Params(token): Params<String>) -> laravel::Result<Redirect> {
//!     let claim = Impersonation::consume(&token).await?;      // checks tenant, expiry and reuse
//!     let user = User::find(claim.user_id.parse::<i64>()?).await?.or_abort(404)?;
//!     auth.login(&user).await?;
//!     Ok(Redirect::to(claim.redirect_url))
//! }
//! // routes: central creates the token with `Impersonation::create_token(..)`;
//! // the tenant route sits behind `initialize_by_domain`.
//! ```

use crate::config::TenancyConfig;
use crate::tenancy::Tenancy;
use crate::{Error, Tenants};
use laravel::model::{create, model};
use laravel::time::Timestamp;
use sha2::{Digest, Sha256};

/// A stored token. It holds the hash of the token, never the token.
#[model(table = "tenant_impersonation_tokens", connection = "central")]
pub struct ImpersonationToken {
    pub id: i64,
    pub token_hash: String,
    pub tenant_id: String,
    pub user_id: String,
    pub auth_guard: Option<String>,
    pub redirect_url: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// What a consumed token says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub tenant_id: String,
    pub user_id: String,
    pub auth_guard: Option<String>,
    /// A path on the tenant's site, such as `/dashboard`.
    pub redirect_url: String,
}

fn hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

/// A redirect target must be a path on the same site. An absolute URL, a protocol-relative one
/// (`//host`) or a backslash trick would turn the login link into an open redirect.
pub(crate) fn assert_local_path(path: &str) -> laravel::Result<()> {
    let ok = path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.chars().any(char::is_control);
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidRedirect(path.chars().take(80).collect()).into())
    }
}

pub struct Impersonation;

impl Impersonation {
    /// Make a one-time token that lets someone log in as `user_id` of `tenant_id`, then land on
    /// `redirect_url` (a path). The token is returned once; only its hash is stored.
    pub async fn create_token(
        tenant_id: &str,
        user_id: impl ToString,
        redirect_url: &str,
        auth_guard: Option<&str>,
    ) -> laravel::Result<String> {
        assert_local_path(redirect_url)?;
        let user_id = user_id.to_string();
        if user_id.is_empty() || user_id.len() > 255 {
            return Err(laravel::Error::msg(
                "the user id must be 1 to 255 characters",
            ));
        }
        if Tenants::find(tenant_id).await?.is_none() {
            return Err(Error::NoSuchTenant(tenant_id.to_owned()).into());
        }
        let token = laravel::str::random(40);
        let token_hash = hash(&token);
        Tenancy::central(async {
            create!(ImpersonationToken {
                token_hash,
                tenant_id: tenant_id.to_owned(),
                user_id,
                auth_guard: auth_guard.map(str::to_owned),
                redirect_url: redirect_url.to_owned()
            })
            .await
        })
        .await?;
        Ok(token)
    }

    /// Use a token. It works once, only inside the tenant it was made for, and only while it is
    /// younger than `TenancyConfig::impersonation_ttl`. Every failure is the same
    /// `InvalidImpersonationToken` (403), so a caller learns nothing about why.
    pub async fn consume(token: &str) -> laravel::Result<Claim> {
        let denied = || -> laravel::Error { Error::InvalidImpersonationToken.into() };
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let Some(tenant) = Tenancy::tenant_id() else {
            return Err(denied());
        };
        let wanted = hash(token);
        let row = Tenancy::central(async {
            ImpersonationToken::query()
                .filter(ImpersonationToken::token_hash.eq(wanted))
                .first()
                .await
        })
        .await?
        .ok_or_else(denied)?;
        if row.tenant_id != tenant {
            return Err(denied()); // left unused: the right tenant can still redeem it
        }

        // Claim it with one conditional delete, so two requests cannot both succeed.
        let claimed = Tenancy::central(async {
            ImpersonationToken::query()
                .filter(ImpersonationToken::id.eq(row.id))
                .delete()
                .await
        })
        .await?;
        if claimed != 1 || row.created_at < Timestamp::now() - config.impersonation_ttl {
            return Err(denied());
        }
        Ok(Claim {
            tenant_id: row.tenant_id,
            user_id: row.user_id,
            auth_guard: row.auth_guard,
            redirect_url: row.redirect_url,
        })
    }

    /// Delete tokens that are past their lifetime (`PurgeImpersonationTokens`). Returns how many.
    pub async fn purge_expired() -> laravel::Result<usize> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let cutoff = Timestamp::now() - config.impersonation_ttl;
        let deleted = Tenancy::central(async {
            ImpersonationToken::query()
                .filter(ImpersonationToken::created_at.lt(cutoff))
                .delete()
                .await
        })
        .await?;
        Ok(deleted as usize)
    }
}
