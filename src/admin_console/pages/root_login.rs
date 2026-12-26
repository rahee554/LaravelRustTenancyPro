//! The pages of the database administrators' logins. They show the server and the user, and never
//! the password or that it has a certain length.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form};
use super::confirm::{self, Danger};
use super::parts::{self, Frame};
use super::root_login_form::fields;
use crate::admin_console::actions::tenants_server;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::pool::ConnectionEngine;
use crate::root_login::check::Report;
use crate::root_login::store::{self, Stored};
use crate::root_login::{Family, RootLogin, seal};

pub(crate) const NO_TABLE: &str =
    "The table for stored logins is not there yet. Run `migrate` on the central database first.";
pub(crate) const NONE_STORED: &str = "No login is stored.";

const INTRO: &str = "The login of the database administrator (`root`, or a user with the same \
     rights) that creates and drops tenant databases and their users. Without a stored login the \
     connection from the application's configuration is used.";
const PROTECTS: &str = "The server, the user and the password are stored encrypted with \
     `TENANCY_PRO_ROOT_KEY`, or with `APP_KEY` when that is not set. A copy of the database alone \
     does not reveal them. Whoever has both the database and the key can decrypt them, so keep the \
     key out of the database's backups. The password is never shown again.";
const NO_FALLBACK: &str = "While a login is stored, only that login is used. When it cannot be \
     decrypted or the server refuses it, creating and deleting tenants stops with a message.";

/// The page of one kind of server, below the prefix.
pub(crate) const fn address(family: Family) -> &'static str {
    match family {
        Family::MySql => "/databases/logins/mysql",
        Family::Postgres => "/databases/logins/pgsql",
    }
}

pub(crate) const fn remove_address(family: Family) -> &'static str {
    match family {
        Family::MySql => "/databases/logins/remove/mysql",
        Family::Postgres => "/databases/logins/remove/pgsql",
    }
}

const fn test_address(family: Family) -> &'static str {
    match family {
        Family::MySql => "/databases/logins/test/mysql",
        Family::Postgres => "/databases/logins/test/pgsql",
    }
}

const fn title(family: Family) -> &'static str {
    match family {
        Family::MySql => "MySQL or MariaDB root login",
        Family::Postgres => "PostgreSQL admin login",
    }
}

/// What a form was made for: it is refused when another login has been stored since.
pub(crate) fn seen(stored: Option<&Stored>) -> String {
    stored.map_or_else(|| "none".to_owned(), Stored::mark)
}

fn answer(frame: &Frame<'_>, title: &str, content: Html) -> Response {
    frame.answer(StatusCode::OK, "databases", title, content)
}

/// Shown after a redirect that carries `name` in its query.
fn notice(frame: &Frame<'_>, name: &str, words: &'static str) -> Html {
    match params::get(&frame.arrival.query, name) {
        Some(_) => message(words),
        None => Html::default(),
    }
}

fn message(words: &str) -> Html {
    Html::default()
        .raw("<p class=\"message\" role=\"status\">")
        .text(words)
        .raw("</p>")
}

/// Both kinds, and what is stored for each.
pub(super) async fn index(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let mut content = notice(
        frame,
        "removed",
        "The login was removed. The connection from the configuration is used again.",
    )
    .part(parts::paragraph(INTRO));
    if !store::ready(conn).await? {
        content = content.part(parts::paragraph(NO_TABLE));
        return Ok(answer(frame, "Root logins", content));
    }
    let mut rows = Html::default();
    for family in Family::ALL {
        let stored = store::find(conn, family).await?;
        let words = match &stored {
            None => parts::text("Not stored: the configuration is used"),
            Some(row) if seal::open(family, &row.payload).is_ok() => parts::text("Stored"),
            Some(_) => parts::text("Stored, but cannot be read with this server's key"),
        };
        let when = stored.as_ref().map_or_else(
            || parts::quiet("\u{2013}"),
            |row| parts::text(&format::age(frame.arrival.now, row.updated_at)),
        );
        let link = Html::default()
            .raw("<a href=\"")
            .raw(crate::admin_console::routes::PREFIX)
            .raw(address(family))
            .raw("\">")
            .raw(family.label())
            .raw("</a>");
        rows = rows.part(parts::row([link, words, when]));
    }
    content = content
        .part(parts::table(
            "Root logins",
            &["Server", "Login", "Changed"],
            rows,
        ))
        .part(parts::paragraph(PROTECTS))
        .part(parts::paragraph(NO_FALLBACK))
        .part(parts::paragraph(
            "Servers added with `tenancy:server-add` keep their own logins and do not use these.",
        ));
    Ok(answer(frame, "Root logins", content))
}

/// Set or replace one.
pub(super) async fn page(
    frame: &Frame<'_>,
    conn: &Connection,
    family: Family,
) -> laravel::Result<Response> {
    let mut content = confirm::changed(frame)
        .part(notice(
            frame,
            "saved",
            "The login works and was stored. It is used from now on.",
        ))
        .part(notice(
            frame,
            "short",
            "Not every right that creating a tenant needs was found. Test the login to see which.",
        ));
    if !store::ready(conn).await? {
        content = content.part(parts::paragraph(NO_TABLE));
        return Ok(answer(frame, title(family), content));
    }
    let stored = store::find(conn, family).await?;
    let login = match &stored {
        Some(row) => {
            let login = seal::open(family, &row.payload);
            content = content.part(current(frame, family, row, login.as_ref().ok()));
            login.ok()
        }
        None => {
            content = content.part(parts::paragraph(
                "No login is stored: the connection from the configuration is used.",
            ));
            None
        }
    };
    content = content
        .part(parts::heading(if stored.is_some() {
            "Replace the login"
        } else {
            "Store a login"
        }))
        .part(advice(family));
    if let Err(why) = seal::usable() {
        content = content.part(parts::paragraph(&why.to_string()));
        return Ok(answer(frame, title(family), content));
    }
    let server = tenants_server(family).await?;
    let action = Danger {
        path: address(family),
        word: family.key(),
        seen: &seen(stored.as_ref()),
        fields: fields(family, login.as_ref(), server.as_deref()),
        button: "Test and store the login",
    };
    content = content
        .part(confirm::danger(frame, action)?)
        .part(parts::paragraph(PROTECTS))
        .part(parts::paragraph(NO_FALLBACK))
        .part(confirm::link("/databases/logins", "All root logins"));
    Ok(answer(frame, title(family), content))
}

fn advice(family: Family) -> Html {
    let own = match family {
        Family::MySql => {
            "It needs `CREATE` and `DROP`. With a database user for each tenant it also needs \
             `CREATE USER`, `GRANT OPTION` and `SELECT` on `mysql.user`. Tenants without a user of \
             their own still sign in with the application's own login, which needs rights on their \
             databases."
        }
        Family::Postgres => {
            "It needs `CREATEDB` and `CREATEROLE`, or to be a superuser. Use the user that already \
             owns the tenant databases: tables that another user makes in a later migration are \
             not readable by the existing tenants until `tenant:db-users repair` has given them \
             their rights again. It must also be the same server: existing tenants on another one \
             cannot be changed or deleted with this login."
        }
    };
    parts::paragraph(own)
}

/// What is stored now, the test and the way to remove it.
fn current(frame: &Frame<'_>, family: Family, row: &Stored, login: Option<&RootLogin>) -> Html {
    let mut facts = Vec::new();
    if let Some(login) = login {
        facts.push(("Server", parts::text(&login.server())));
        facts.push(("User", parts::text(&login.username)));
        facts.push(("Protection (TLS)", parts::text(login.tls.as_str())));
        facts.push(("Password", parts::text("Stored, never shown")));
    }
    facts.push(("Stored by", parts::text(&row.updated_by)));
    let age = format::age(frame.arrival.now, row.updated_at);
    facts.push(("Stored", parts::text(&age)));
    let html = parts::heading("Stored login").part(parts::facts(facts));
    let html = if login.is_some() {
        html.part(form(
            frame,
            test_address(family),
            Html::default(),
            "Test the stored login",
            Look::Plain,
        ))
    } else {
        html.part(message(
            "It cannot be read with this server's key, so creating and deleting tenants is \
             refused. Put the earlier key back, or replace or remove the login.",
        ))
    };
    html.part(confirm::link(remove_address(family), "Remove this login"))
}

/// The page that removes a stored login.
pub(super) async fn remove(
    frame: &Frame<'_>,
    conn: &Connection,
    family: Family,
) -> laravel::Result<Response> {
    let content = confirm::changed(frame);
    let content = match store::find(conn, family).await? {
        None => content.part(parts::paragraph(NONE_STORED)),
        Some(row) => {
            let action = Danger {
                path: remove_address(family),
                word: family.key(),
                seen: &seen(Some(&row)),
                fields: Html::default(),
                button: "Remove the login",
            };
            content
                .part(confirm::list([
                    "The stored login is deleted. The user on the database server stays as it is.",
                    "Creating and deleting tenants uses the connection from the application's \
                     configuration again. If that one has no right to do so, it fails.",
                ]))
                .part(confirm::danger(frame, action)?)
        }
    };
    let content = content.part(confirm::link(address(family), "Back to the login"));
    Ok(answer(frame, title(family), content))
}

fn yes(found: Option<bool>) -> Html {
    parts::text(match found {
        Some(true) => "Yes",
        Some(false) => "Not found",
        None => "Could not be read",
    })
}

/// What a test found, or why it failed.
pub(crate) fn tested(
    frame: &Frame<'_>,
    family: Family,
    report: Result<&Report, &String>,
) -> Response {
    let html = parts::heading("Test of the stored login");
    let html = match report {
        Err(why) => html.part(message(why)).part(parts::paragraph(
            "Creating and deleting tenants fails until this is solved.",
        )),
        Ok(report) => found(html.part(message("The login works.")), report),
    };
    let html = html.part(confirm::link(address(family), "Back to the login"));
    answer(frame, title(family), html)
}

fn found(html: Html, report: &Report) -> Html {
    let postgres = report.engine == ConnectionEngine::Postgres;
    let users = if postgres {
        "May create roles (needed)"
    } else {
        "May create users and give them rights"
    };
    let mut html = html.part(parts::facts([
        ("Server version", parts::text(&report.version)),
        ("May create databases", yes(report.rights.databases)),
        (users, yes(report.rights.users)),
    ]));
    if !postgres {
        html = html.part(parts::paragraph(
            "Users are needed only when each tenant gets a database user of its own. Rights that \
             come from a role are not seen here. Nothing was created by this test.",
        ));
    }
    if report.others > 0 {
        html = html.part(message(&format!(
            "{} tenant databases on this server belong to another user. See the note on the page \
             of the login before you migrate them.",
            report.others
        )));
    }
    html
}
