//! Storing, testing and removing the database administrator's login. The password comes in and
//! never goes out: no answer, no audit row and no log line has it.

use laravel::http::{Request, Response, StatusCode};

use super::Post;
use super::danger::changed;
use super::jobs::incomplete;
use crate::admin_console::audit_log;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::pages::root_login as page;
use crate::admin_console::params;
use crate::commands::ServerDirectory;
use crate::database::endpoint::split_endpoint;
use crate::optional::optional;
use crate::pool::ConnectionEngine;
use crate::root_login::{Family, Fields, RootLogin, check::check, seal, store};
use crate::secret::Secret;

const UNPROCESSABLE: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

/// Every field but the password, so that nothing derived for a form can show it.
#[laravel::input]
struct LoginForm {
    seen: Option<String>,
    host: Option<String>,
    port: Option<String>,
    username: Option<String>,
    tls: Option<String>,
    ca_file: Option<String>,
}

/// The password exactly as typed. The framework trims a form's fields; a password may begin or end
/// with a space.
fn password(request: &Request) -> Secret {
    let body = request.content().map(|body| &body[..]);
    let raw = body
        .unwrap_or_default()
        .split(|byte| *byte == b'&')
        .find_map(|field| field.strip_prefix(b"password="))
        .and_then(|value| std::str::from_utf8(value).ok())
        .unwrap_or_default();
    Secret::new(params::decode(raw))
}

fn read(family: Family, form: &LoginForm, password: Secret) -> Result<RootLogin, &'static str> {
    let text = |field: &Option<String>| field.as_deref().unwrap_or_default().trim().to_owned();
    let (host, username) = (text(&form.host), text(&form.username));
    let (tls, ca_file) = (text(&form.tls), text(&form.ca_file));
    let fields = Fields {
        host: &host,
        // 0 is refused.
        port: text(&form.port).parse().unwrap_or(0),
        username: &username,
        password,
        tls: &tls,
        ca_file: &ca_file,
    };
    let engine = match family {
        // The server says which of the two it is before anything is stored.
        Family::MySql => ConnectionEngine::MySql,
        Family::Postgres => ConnectionEngine::Postgres,
    };
    RootLogin::new(family, engine, fields)
}

/// The server new MySQL tenants are placed on. A login for another one would only make every
/// creation fail (the check of security review H1).
pub(crate) async fn tenants_server(family: Family) -> laravel::Result<Option<String>> {
    if family != Family::MySql {
        return Ok(None);
    }
    let directory = optional::<dyn ServerDirectory>().await?;
    Ok(directory.map(|directory| directory.default_server()))
}

fn is_same_server(login: &RootLogin, server: &str) -> bool {
    split_endpoint(server)
        .is_ok_and(|(host, port)| host.eq_ignore_ascii_case(&login.host) && port == login.port)
}

/// Whether what makes and drops tenant databases finds `payload` where it looks.
async fn is_found(family: Family, payload: &str) -> laravel::Result<bool> {
    let central = crate::request_path::central_name().await?;
    let found = store::find(&laravel::db::connection(&central)?, family).await?;
    Ok(found.is_some_and(|row| row.payload == payload))
}

/// Checks the login on its server, then stores it, encrypted.
async fn put(post: &Post<'_>, login: RootLogin) -> Result<bool, String> {
    let family = login.family;
    let failed = |error: laravel::Error| {
        audit_log::log_failure("database login", &error);
        "The login could not be stored.".to_owned()
    };
    let report = check(&login).await?;
    let login = RootLogin {
        engine: report.engine,
        ..login
    };
    let payload = seal::seal(&login).map_err(|error| error.to_string())?;
    let row = store::Stored {
        payload,
        updated_by: post.session.operator.clone(),
        updated_at: post.arrival.now,
    };
    store::save(post.conn, family, &row).await.map_err(failed)?;
    if !is_found(family, &row.payload).await.map_err(failed)? {
        store::clear(post.conn, family).await.map_err(failed)?;
        return Err(
            "The console and the tenants use different central databases, so the login would \
             have no effect. Nothing was stored."
                .to_owned(),
        );
    }
    Ok(report.is_short())
}

pub(super) async fn save(
    post: &Post<'_>,
    request: &mut Request,
    family: Family,
) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<LoginForm>(request).await else {
        return Ok(incomplete(post));
    };
    if !store::ready(post.conn).await? {
        return Ok(post.refuse(UNPROCESSABLE, page::NO_TABLE));
    }
    if let Err(why) = seal::usable() {
        return Ok(post.refuse(UNPROCESSABLE, &why.to_string()));
    }
    let stored = store::find(post.conn, family).await?;
    let address = page::address(family);
    if form.seen.as_deref() != Some(page::seen(stored.as_ref()).as_str()) {
        return changed(post, address).await;
    }
    let login = match read(family, &form, password(request)) {
        Ok(login) => login,
        Err(why) => return Ok(post.refuse(UNPROCESSABLE, why)),
    };
    if let Some(server) = tenants_server(family).await?
        && !is_same_server(&login, &server)
    {
        let words = format!(
            "New tenants are placed on the server {server}. Enter exactly this host and its port."
        );
        return Ok(post.refuse(UNPROCESSABLE, &words));
    }
    let detail = format!("{}, TLS {}", login.server(), login.tls.as_str());
    let act = Act {
        actor: &post.session.operator,
        action: "database.login.save",
        target: family.key(),
        detail: &detail,
    };
    let done = audited::run(post.conn, post.arrival, act, put(post, login)).await?;
    Ok(match done {
        Ok(false) => post.go(&format!("{address}?saved=1")),
        Ok(true) => post.go(&format!("{address}?saved=1&short=1")),
        Err(why) => post.refuse(UNPROCESSABLE, &why),
    })
}

/// Tests the stored login. The answer is the page itself, with what was found.
pub(super) async fn test(post: &Post<'_>, family: Family) -> laravel::Result<Response> {
    let Some(stored) = store::find(post.conn, family).await? else {
        return Ok(post.refuse(UNPROCESSABLE, page::NONE_STORED));
    };
    let login = match seal::open(family, &stored.payload) {
        Ok(login) => login,
        Err(why) => return Ok(post.refuse(UNPROCESSABLE, &why.to_string())),
    };
    let act = Act {
        actor: &post.session.operator,
        action: "database.login.test",
        target: family.key(),
        detail: &login.server(),
    };
    let work = async { check(&login).await.map_err(str::to_owned) };
    let done = audited::run(post.conn, post.arrival, act, work).await?;
    Ok(page::tested(&post.frame(), family, done.as_ref()))
}

pub(super) async fn remove(
    post: &Post<'_>,
    request: &mut Request,
    family: Family,
) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<LoginForm>(request).await else {
        return Ok(incomplete(post));
    };
    let Some(stored) = store::find(post.conn, family).await? else {
        return Ok(post.refuse(UNPROCESSABLE, page::NONE_STORED));
    };
    if form.seen.as_deref() != Some(page::seen(Some(&stored)).as_str()) {
        return changed(post, page::remove_address(family)).await;
    }
    let act = Act {
        actor: &post.session.operator,
        action: "database.login.remove",
        target: family.key(),
        detail: "",
    };
    let work = async {
        store::clear(post.conn, family).await.map_err(|error| {
            audit_log::log_failure("database login", &error);
            "The login could not be removed.".to_owned()
        })
    };
    let done = audited::run(post.conn, post.arrival, act, work).await?;
    Ok(match done {
        Ok(()) => post.go("/databases/logins?removed=1"),
        Err(why) => post.refuse(UNPROCESSABLE, &why),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_only_for_the_server_the_tenants_are_on() {
        let fields = Fields {
            host: "DB.internal",
            port: 3306,
            username: "root",
            password: Secret::new("x"),
            tls: "require",
            ca_file: "",
        };
        let login = RootLogin::new(Family::MySql, ConnectionEngine::MySql, fields).unwrap();
        assert!(is_same_server(&login, "db.internal"));
        assert!(is_same_server(&login, "DB.INTERNAL:3306"));
        for other in ["db.internal:3307", "127.0.0.1", ""] {
            assert!(!is_same_server(&login, other), "{other}");
        }
    }
}
