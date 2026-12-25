//! The key for a login limit counted per tenant.
//!
//! `Auth::attempt(..).throttle(..)` counts by login and client network, without the tenant
//! (`laravel-rust-http-0.5.0/src/auth/guard.rs:1125`), and clears that count after a successful
//! sign-in (`:1173`). On a cache store that tenants share, someone with an account on tenant A
//! could clear the count for the same login on tenant B and go on guessing there.

use laravel::http::Request;
use laravel::str::Str;

use super::context::TenantContext;

/// The key that counts sign-in attempts for `login` on this request's tenant, for use with
/// [`laravel::rate_limit`]: `tenant:<id>|login:<login>|<network>`. `None` without a
/// [`TenantContext`]; refuse the request then.
///
/// Like the framework's own key, it ignores case, accents and surrounding whitespace in the login,
/// and counts by [`Request::ip_network`].
///
/// Count the attempt before checking the password, so concurrent requests cannot pass the limit,
/// and clear the key after success. Do not also call `.throttle()` on the attempt: that count is
/// the one tenants share.
///
/// ```no_run
/// use laravel::OrAbort;
/// use laravel::auth::Auth;
/// use laravel::hash::Password;
/// use laravel::http::Request;
/// use laravel::rate_limit::{self, Limit};
/// use laravel_rust_tenancy_pro::middleware::tenant_login_key;
///
/// # async fn sign_in<User: laravel::auth::Authenticatable>(
/// #     auth: Auth<User>, request: &Request, email: &str, password: &Password,
/// # ) -> laravel::Result<()> {
/// let key = tenant_login_key(request, email).or_abort(404)?;
///
/// rate_limit::attempt(&key, Limit::per_minute(5)).await??; // 429 over the limit
/// auth.attempt(email, password).await?;
/// rate_limit::clear(&key).await?;
/// # Ok(())
/// # }
/// ```
#[must_use]
pub fn tenant_login_key(request: &Request, login: &str) -> Option<String> {
    let context = request.extension::<TenantContext>()?;
    Some(format!(
        "tenant:{}|login:{}|{}",
        context.tenant().id,
        login.trim().ascii().to_lowercase(),
        request.ip_network()
    ))
}

#[cfg(test)]
mod tests;
