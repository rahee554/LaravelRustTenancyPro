//! The database administrators' logins, without a database server: what is stored, who may change
//! it, and what privileged work then uses.

use super::{Owner, hidden, owner};
use crate::admin_console::now;
use crate::admin_console::role::AdminRole;
use crate::admin_console::tests::central;
use crate::pool::ConnectionEngine;
use crate::root_login::{Family, Fields, RootLogin, seal, store};
use crate::secret::Secret;

const PAGE: &str = "/databases/logins/mysql";
const REMOVE: &str = "/databases/logins/remove/mysql";
const PASSWORD: &str = "hunter2-root";

impl Owner {
    /// Stores a login as the console does after its test.
    async fn store_login(&self) -> String {
        let fields = Fields {
            host: "db.internal",
            port: 3307,
            username: "root-user-x",
            password: Secret::new(PASSWORD),
            tls: "require",
            ca_file: "",
        };
        let login = RootLogin::new(Family::MySql, ConnectionEngine::MariaDb, fields).unwrap();
        self.site
            .app
            .scope(async || {
                let row = store::Stored {
                    payload: seal::seal(&login).expect("encrypts"),
                    updated_by: "alice".to_owned(),
                    updated_at: now(),
                };
                let saved = store::save(&central(), Family::MySql, &row).await;
                saved.expect("stores");
                row.payload
            })
            .await
    }

    async fn stored_login(&self) -> Option<store::Stored> {
        self.site
            .app
            .scope(async || store::find(&central(), Family::MySql).await.expect("reads"))
            .await
    }
}

#[laravel::test]
async fn the_page_shows_the_server_and_never_the_password() {
    let owner = owner().await;
    let payload = owner.store_login().await;
    for part in [PASSWORD, "root-user-x", "db.internal"] {
        assert!(!payload.contains(part), "{part}");
    }
    for path in ["/databases/logins", PAGE, REMOVE] {
        assert!(!owner.page(path).await.contains(PASSWORD), "{path}");
    }
    let page = owner.page(PAGE).await;
    assert!(page.contains("db.internal:3307"), "{page}");
    assert!(page.contains("type=\"password\""));
}

#[laravel::test]
async fn only_an_owner_may_look_or_change() {
    let owner = owner().await;
    owner.store_login().await;
    let seen = hidden(&owner.page(REMOVE).await, "seen");
    for role in [AdminRole::Operator, AdminRole::Viewer] {
        owner.become_role(role).await;
        assert_eq!(owner.get(PAGE).await.status().as_u16(), 403);
        let fields = [("seen", seen.as_str()), ("confirm", "mysql")];
        let answer = owner.post(REMOVE, &fields).await;
        assert_eq!(answer.status().as_u16(), 403);
    }
    assert!(owner.stored_login().await.is_some());
}

#[laravel::test]
async fn removing_needs_the_typed_word_and_is_audited() {
    let owner = owner().await;
    owner.store_login().await;
    let seen = hidden(&owner.page(REMOVE).await, "seen");
    let wrong = [("seen", seen.as_str()), ("confirm", "pgsql")];
    let answer = owner.post(REMOVE, &wrong).await;
    assert_eq!(answer.status().as_u16(), 422);
    // A form made for another login.
    let old = [("seen", "none"), ("confirm", "mysql")];
    let answer = owner.post(REMOVE, &old).await;
    assert!(answer.header("location").unwrap().ends_with("changed=1"));
    assert!(owner.stored_login().await.is_some());

    let right = [("seen", seen.as_str()), ("confirm", "mysql")];
    let answer = owner.post(REMOVE, &right).await;
    assert_eq!(answer.status().as_u16(), 303, "{}", answer.text());
    assert!(owner.stored_login().await.is_none());
    for outcome in ["started", "done"] {
        let rows = owner.site.audited("database.login.remove", outcome).await;
        assert_eq!(rows, 1, "{outcome}");
    }
}

#[laravel::test]
async fn a_login_that_does_not_work_is_not_stored_and_not_repeated() {
    let owner = owner().await;
    let fields = [
        ("seen", "none"),
        ("confirm", "mysql"),
        ("host", "127.0.0.1"),
        ("port", "1"),
        ("username", "root"),
        ("password", PASSWORD),
        ("tls", "disable"),
    ];
    let answer = owner.post(PAGE, &fields).await;
    assert_eq!(answer.status().as_u16(), 422);
    assert!(!answer.text().contains(PASSWORD));
    assert!(owner.stored_login().await.is_none());
    assert_eq!(owner.site.audited("database.login.save", "failed").await, 1);
}

/// What creating and dropping tenants connects with.
#[cfg(feature = "mysql")]
#[laravel::test]
async fn a_stored_login_replaces_the_configured_one_and_never_falls_back() {
    use crate::admin_console::tests::CENTRAL;
    use crate::root_login::admin_connection;

    let owner = owner().await;
    let used = async || {
        owner
            .site
            .app
            .scope(async || admin_connection(Family::MySql, CENTRAL, "configured").await)
            .await
    };
    assert_eq!(used().await.unwrap(), "configured");
    owner.store_login().await;
    let name = used().await.unwrap();
    assert!(name.starts_with("tenancy_pro_root_mysql_"), "{name}");
    owner
        .site
        .app
        .scope(async || {
            let config = laravel::db::manager().configuration(&name).unwrap();
            assert!(!format!("{config:?}").contains(PASSWORD));
            let row = store::Stored {
                payload: "not for this key".to_owned(),
                updated_by: "alice".to_owned(),
                updated_at: now(),
            };
            let saved = store::save(&central(), Family::MySql, &row).await;
            saved.expect("stores");
        })
        .await;
    let refused = used().await.unwrap_err().to_string();
    assert!(refused.contains("cannot be read"), "{refused}");
}
