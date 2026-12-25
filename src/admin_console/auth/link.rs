//! Making a sign-in link (ADR-0013 section 5). The verifier travels in the URL fragment, which
//! browsers do not send, and only its hash is stored.

use super::redeem::VERIFIER_LENGTH;
use super::{keys, random};
use crate::admin_console::access::tenant_owns;
use crate::admin_console::audit_log;
use crate::admin_console::directory::role_of;
use crate::admin_console::routes::{PREFIX, SELECTOR_LENGTH};
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::start::Switch;
use crate::admin_console::store::{factors, sign_ins};
use crate::secret::Secret;

/// A single-use sign-in link for an operator, valid for 10 minutes, as `tenancy:admin-link`
/// prints it. An application may hand one to a user it has signed in itself; the console still
/// asks for the one-time code and the console's token. The link is a secret: never log it.
///
/// # Errors
///
/// Fails when the console is off, when the operator is unknown or
/// disabled or has no code while one is required, and when a tenant owns the console's host.
pub async fn sign_in_link(operator: &str) -> laravel::Result<String> {
    make_link(operator, "application").await
}

/// [`sign_in_link`], with the name the audit log gives whoever asked.
pub(crate) async fn make_link(operator: &str, actor: &str) -> laravel::Result<String> {
    let switch = laravel::resolve::<Switch>().await?;
    let Some(armed) = switch.0.get() else {
        return Err(laravel::Error::msg(
            "the admin console is off (TENANCY_PRO_ADMIN): no link is made",
        ));
    };
    let mount = &armed.mount;
    let config = laravel::config();
    let settings = config.section::<AdminSettings>();
    if role_of(operator).await?.is_none() {
        return Err(laravel::Error::msg("no enabled operator has this name"));
    }
    let conn = crate::admin_console::central()?;
    if settings.second_factor && factors::find(&conn, operator).await?.is_none() {
        return Err(laravel::Error::msg(
            "this operator has no one-time code yet: run tenancy:admin-totp",
        ));
    }
    if tenant_owns(&conn, &mount.host).await? {
        return Err(laravel::Error::msg(
            "a tenant owns the admin console's host; no link is made",
        ));
    }

    let selector = random(SELECTOR_LENGTH)?;
    let verifier = Secret::new(random(VERIFIER_LENGTH)?);
    let stored = keys::stored_selector(&armed.key, &selector);
    let now = crate::admin_console::now();
    let expires_at = now.saturating_add(sign_ins::LINK_LIFETIME);
    let hash = keys::verifier_mac(
        &armed.key,
        operator,
        &selector,
        verifier.expose(),
        expires_at,
    );
    conn.transaction(async |_| {
        audit_log::by(&conn, actor, "link.create", operator).await?;
        sign_ins::replace(&conn, &stored, operator, &hash, now).await
    })
    .await?;

    let origin = origin(&mount.host, mount.loopback, &config.app.url);
    Ok(format!(
        "{origin}{PREFIX}/sign-in/{selector}#{}",
        verifier.expose()
    ))
}

/// `https://<host>`. On a loopback host, the application's own URL when it names that host, so a
/// development server's scheme and port are kept.
fn origin(host: &str, loopback: bool, app_url: &str) -> String {
    if loopback && let Some((scheme, rest)) = app_url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        let name = match authority.rsplit_once(':') {
            Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => authority,
        };
        if name.eq_ignore_ascii_case(host) {
            return format!("{scheme}://{authority}");
        }
    }
    format!("https://{host}")
}

#[cfg(test)]
mod tests {
    use super::origin;

    #[test]
    fn only_a_loopback_host_takes_the_applications_scheme_and_port() {
        let url = "http://localhost:8000/app";
        assert_eq!(origin("localhost", true, url), "http://localhost:8000");
        assert_eq!(origin("127.0.0.1", true, url), "https://127.0.0.1");
        assert_eq!(
            origin("admin.test", false, "http://admin.test:81"),
            "https://admin.test"
        );
    }
}
