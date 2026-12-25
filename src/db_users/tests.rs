//! The service over a fake server and a real central table (SQLite). The crash test stops the
//! fake at every call of every action in turn and checks the tenant still logs in, then that the
//! next runs repair what was left.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::AssertSqlSafe;

use super::port::classify;
use super::*;
use crate::backend::BoxFuture;
use crate::middleware::test_support::{every_configuration, every_stored};
use crate::pool::ConnectionEngine;
use crate::tenant::DatabaseName;

/// An account on the fake server.
#[derive(Clone)]
struct Account {
    password: String,
    marked: bool,
    granted: bool,
}

#[derive(Default)]
struct Server {
    accounts: BTreeMap<String, Account>,
    calls: usize,
    /// The call at which the process "dies": it and every later call fail.
    dies_at: Option<usize>,
    made: usize,
}

#[derive(Default)]
struct Fake(Mutex<Server>);

impl Fake {
    fn step(&self) -> BackendResult<MutexGuard<'_, Server>> {
        let mut server = self.0.lock().unwrap();
        let call = server.calls;
        server.calls += 1;
        if server.dies_at.is_some_and(|at| call >= at) {
            return Err(BackendError::new("crashed"));
        }
        Ok(server)
    }

    fn server(&self) -> MutexGuard<'_, Server> {
        self.0.lock().unwrap()
    }

    fn logs_in(&self, user: &str, password: &str) -> bool {
        self.server()
            .accounts
            .get(user)
            .is_some_and(|a| a.password == password && a.granted)
    }
}

impl DbAccounts for Fake {
    fn names(&self, database: &DatabaseName) -> BackendResult<[String; 2]> {
        Ok([
            format!("u_{}", database.as_str()),
            format!("v_{}", database.as_str()),
        ])
    }

    fn needs_user_host(&self) -> bool {
        false
    }

    fn new_user_host(&self) -> Option<String> {
        None
    }

    fn check<'a>(&'a self, target: &'a AccountTarget) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            target.check_engine(ConnectionEngine::MySql).await?;
            self.step().map(|_| ())
        })
    }

    fn find<'a>(
        &'a self,
        _: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<Found>> {
        Box::pin(async move {
            let server = self.step()?;
            Ok(match server.accounts.get(account) {
                None => Found::Missing,
                Some(a) if a.marked => Found::Ours,
                Some(_) => Found::Foreign,
            })
        })
    }

    fn login<'a>(
        &'a self,
        _: &'a AccountTarget,
        account: &'a str,
        password: &'a Secret,
    ) -> BoxFuture<'a, BackendResult<Login>> {
        Box::pin(async move {
            let server = self.step()?;
            Ok(match server.accounts.get(account) {
                Some(a) if a.password == password.expose() && a.granted => Login::Works,
                Some(a) if a.password == password.expose() => Login::Denied,
                _ => Login::Refused,
            })
        })
    }

    fn create<'a>(
        &'a self,
        _: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<Secret>> {
        Box::pin(async move {
            // Two calls, as on MySQL: the account, then the grant.
            let password = {
                let mut server = self.step()?;
                if server.accounts.contains_key(account) {
                    return Err(BackendError::new("the account exists"));
                }
                server.made += 1;
                let password = format!("pw-secret-{}", server.made);
                let made = Account {
                    password: password.clone(),
                    marked: true,
                    granted: false,
                };
                server.accounts.insert(account.to_owned(), made);
                password
            };
            let mut server = self.step()?;
            if let Some(a) = server.accounts.get_mut(account) {
                a.granted = true;
            }
            Ok(Secret::new(password))
        })
    }

    fn adopt<'a>(
        &'a self,
        _: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            if let Some(a) = self.step()?.accounts.get_mut(account) {
                a.marked = true;
            }
            Ok(())
        })
    }

    fn grant<'a>(
        &'a self,
        _: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            if let Some(a) = self.step()?.accounts.get_mut(account) {
                a.granted = true;
            }
            Ok(())
        })
    }

    fn drop_account<'a>(
        &'a self,
        _: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.step()?.accounts.remove(account);
            Ok(())
        })
    }
}

const COLUMNS: &str = "id TEXT PRIMARY KEY, `database` TEXT, database_mode TEXT, db_host TEXT, \
    db_port INTEGER, db_username TEXT, db_password TEXT, db_user_host TEXT, db_engine TEXT, \
    provisioning INTEGER NOT NULL DEFAULT 0, updated_at TEXT";

async fn exec(sql: &str) {
    let conn = laravel::db::connection("central").unwrap();
    conn.query(AssertSqlSafe(sql.to_owned()))
        .statement()
        .await
        .unwrap();
}

async fn stored() -> (Option<String>, Option<String>) {
    let conn = laravel::db::connection("central").unwrap();
    let row = conn
        .query("SELECT db_username, db_password FROM tenants WHERE id = 'acme'")
        .select_one()
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("db_username").unwrap(),
        row.try_get("db_password").unwrap(),
    )
}

/// What the tenant row names logs in (a tenant without an account uses the shared login).
async fn tenant_can_log_in(fake: &Fake) -> bool {
    match stored().await {
        (Some(user), Some(password)) => fake.logs_in(&user, &password),
        (None, None) => true,
        _ => false,
    }
}

/// Runs `test` in an application whose central database holds the tenant `acme`.
async fn with_tenant(name: &str, test: impl AsyncFnOnce(Arc<Fake>, DbUsers)) {
    let file = format!("tp_db_users_{name}_{}.sqlite", std::process::id());
    let path = std::env::temp_dir().join(file);
    let _ = std::fs::remove_file(&path);
    let database = path.clone();
    let app = Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_config(move |config, _| {
            let options = SqliteOptions::new()
                .filename(&database)
                .create_if_missing(true);
            let connections = &mut config.database.connections;
            connections.insert("central".into(), ConnectionConfig::sqlite(options));
            config.database.default = "central".into();
        })
        .create();
    app.scope(async move || {
        exec(&format!("CREATE TABLE tenants ({COLUMNS})")).await;
        exec(
            "INSERT INTO tenants (id, `database`, database_mode) \
             VALUES ('acme', 'tenant_acme', 'dedicated')",
        )
        .await;
        let fake = Arc::new(Fake::default());
        test(fake.clone(), DbUsers::new("central", fake)).await;
        laravel::db::connection("central").unwrap().close().await;
    })
    .await;
    let _ = std::fs::remove_file(&path);
}

#[laravel::test]
async fn rotation_keeps_the_old_password_until_retire() {
    with_tenant("rotate", async |fake, users| {
        users.run("acme", Action::Create).await.unwrap();
        let (old_user, old_password) = stored().await;
        let report = users.run("acme", Action::Rotate).await.unwrap();
        assert_eq!(report.switched, Some(("v_tenant_acme".to_owned(), false)));
        assert!(tenant_can_log_in(&fake).await);
        let (old_user, old_password) = (old_user.unwrap(), old_password.unwrap());
        assert!(fake.logs_in(&old_user, &old_password), "old still works");
        let again = users.run("acme", Action::Rotate).await.unwrap_err();
        assert!(again.to_string().contains("run retire"), "{again}");
        let (_, state) = users.state("acme").await.unwrap();
        assert!(state.contains("u_tenant_acme still exists"), "{state}");
        users.run("acme", Action::Retire).await.unwrap();
        assert!(!fake.logs_in(&old_user, &old_password));
        assert!(tenant_can_log_in(&fake).await);
        let shown = format!("{report:?} {again}");
        assert!(!shown.contains("pw-secret"), "{shown}");
    })
    .await;
}

#[laravel::test]
async fn repair_replaces_a_password_that_no_longer_logs_in() {
    with_tenant("repair", async |fake, users| {
        users.run("acme", Action::Create).await.unwrap();
        fake.server()
            .accounts
            .get_mut("u_tenant_acme")
            .unwrap()
            .password = "changed-by-hand".into();
        assert!(users.run("acme", Action::Rotate).await.is_err());
        assert!(users.run("acme", Action::Retire).await.is_err());
        let report = users.run("acme", Action::Repair).await.unwrap();
        assert_eq!(report.switched, Some(("v_tenant_acme".to_owned(), true)));
        assert!(tenant_can_log_in(&fake).await);
    })
    .await;
}

/// After a rotation, servers that have not reloaded the tenant still use the previous account.
#[laravel::test]
async fn repair_keeps_the_previous_account_unless_confirmed() {
    with_tenant("keep_previous", async |fake, users| {
        users.run("acme", Action::Create).await.unwrap();
        let (old_user, old_password) = stored().await;
        let (old_user, old_password) = (old_user.unwrap(), old_password.unwrap());
        users.run("acme", Action::Rotate).await.unwrap();
        fake.server()
            .accounts
            .get_mut("v_tenant_acme")
            .unwrap()
            .password = "refused-from-here".into();
        let refused = users.run("acme", Action::Repair).await.unwrap_err();
        assert!(refused.to_string().contains("--confirm=<id>"), "{refused}");
        assert!(fake.logs_in(&old_user, &old_password), "still works");
        users.repair_dropping_previous("acme").await.unwrap();
        assert!(!fake.logs_in(&old_user, &old_password));
        assert!(tenant_can_log_in(&fake).await);
    })
    .await;
}

#[laravel::test]
async fn accounts_of_others_are_never_touched() {
    with_tenant("foreign", async |fake, users| {
        let theirs = Account {
            password: "theirs".into(),
            marked: false,
            granted: true,
        };
        fake.server()
            .accounts
            .insert("u_tenant_acme".into(), theirs);
        let refused = users.run("acme", Action::Create).await.unwrap_err();
        assert!(refused.to_string().contains("did not make"), "{refused}");
        assert!(fake.logs_in("u_tenant_acme", "theirs"));
        exec("UPDATE tenants SET db_username = 'operator', db_password = 'x'").await;
        for action in [Action::Create, Action::Repair, Action::Rotate] {
            assert!(users.run("acme", action).await.is_err(), "{action:?}");
        }
        users.run("acme", Action::Retire).await.unwrap();
        assert_eq!(fake.server().accounts.len(), 1);
    })
    .await;
}

#[laravel::test]
async fn another_tenants_account_name_is_refused() {
    with_tenant("shared", async |fake, users| {
        exec(
            "INSERT INTO tenants (id, `database`, database_mode, db_username, db_password) \
             VALUES ('beta', 'tenant_beta', 'dedicated', 'v_tenant_acme', 'x')",
        )
        .await;
        let refused = users.run("acme", Action::Create).await.unwrap_err();
        assert!(refused.to_string().contains("another tenant"), "{refused}");
        assert!(fake.server().accounts.is_empty());
    })
    .await;
}

/// The fake is a MySQL server, and the application registered no engine.
#[laravel::test]
async fn a_tenant_on_another_or_an_unknown_engine_is_refused_before_the_server_is_asked() {
    for (engine, served) in [
        ("mysql", true),
        ("mariadb", false),
        ("pgsql", false),
        ("sqlite", false),
        ("oracle", false),
        ("", false),
    ] {
        with_tenant(&format!("engine_{engine}"), async |fake, users| {
            exec(&format!("UPDATE tenants SET db_engine = '{engine}'")).await;
            let done = users.run("acme", Action::Create).await;
            assert_eq!(done.is_ok(), served, "{engine}: {done:?}");
            assert_eq!(users.state("acme").await.is_ok(), served, "{engine}");
            assert_eq!(fake.server().calls > 0, served, "{engine}");
            assert_eq!(stored().await.0.is_some(), served, "{engine}");
        })
        .await;
    }
}

/// No engine and every configuration in the container, every engine a record can name, and accounts
/// of every engine.
#[laravel::test]
async fn accounts_are_managed_only_on_the_engine_the_tenant_is_served_on() {
    let registered = std::iter::once(None).chain(every_configuration().into_iter().map(Some));
    for engines in registered {
        let kinds = engines.as_ref().map(|engines| engines.kinds());
        let app = Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(move |app| {
                if let Some(engines) = engines {
                    app.instance(engines);
                }
            })
            .create();
        for stored in every_stored() {
            let target = AccountTarget {
                id: TenantId::new("acme").unwrap(),
                database: DatabaseName::new("tenant_acme").unwrap(),
                engine: stored,
                host: None,
                port: None,
                user_host: None,
            };
            for accounts in ConnectionEngine::ALL {
                let expected = match (&kinds, stored) {
                    (None, None) => true,
                    (None, Some(stored)) => stored == *accounts,
                    (Some(kinds), None) => kinds[0] == *accounts,
                    (Some(kinds), Some(stored)) => stored == *accounts && kinds.contains(&stored),
                };
                let got = app
                    .scope(async || target.check_engine(*accounts).await)
                    .await;
                assert_eq!(got.is_ok(), expected, "{kinds:?} {stored:?} {accounts}");
            }
        }
    }
}

/// The starting point of an action: nothing, or an account made and (for retire) rotated.
async fn prepare(users: &DbUsers, fake: &Fake, action: Action) {
    if action != Action::Create {
        users.run("acme", Action::Create).await.unwrap();
    }
    if action == Action::Retire {
        users.run("acme", Action::Rotate).await.unwrap();
    }
    if action == Action::Repair {
        let mut server = fake.server();
        server.accounts.get_mut("u_tenant_acme").unwrap().password = "changed".into();
    }
}

#[laravel::test]
async fn a_crash_at_any_call_never_locks_the_tenant_out_and_is_repaired() {
    for action in [
        Action::Create,
        Action::Repair,
        Action::Rotate,
        Action::Retire,
    ] {
        for crash in 0.. {
            let mut finished = false;
            let name = format!("crash_{action:?}_{crash}");
            with_tenant(&name, async |fake, users| {
                prepare(&users, &fake, action).await;
                {
                    let mut server = fake.server();
                    server.dies_at = Some(server.calls + crash);
                }
                finished = users.run("acme", action).await.is_ok();
                fake.server().dies_at = None;
                // Repair starts from a broken login, which only its own success mends.
                if action != Action::Repair {
                    assert!(tenant_can_log_in(&fake).await, "{action:?} crash {crash}");
                }
                // The next runs: retire what is left (when allowed), then the action again.
                let _ = users.run("acme", Action::Retire).await;
                // A repair that died can leave the new account behind: using its name again
                // needs the confirmation.
                let again = match action {
                    Action::Repair => users.repair_dropping_previous("acme").await,
                    _ => users.run("acme", action).await,
                };
                again.unwrap_or_else(|e| panic!("{action:?} crash {crash}: {e}"));
                assert!(tenant_can_log_in(&fake).await, "{action:?} crash {crash}");
            })
            .await;
            if finished {
                break;
            }
            assert!(crash < 20, "{action:?} never finished");
        }
    }
}

#[test]
fn only_a_server_refusal_counts_as_a_refused_login() {
    assert_eq!(classify(Some(1045), Some("28000")), Some(Login::Refused));
    assert_eq!(classify(Some(1044), Some("42000")), Some(Login::Denied));
    assert_eq!(classify(Some(1040), Some("08004")), None);
    assert_eq!(classify(None, Some("28P01")), Some(Login::Refused));
    assert_eq!(classify(None, Some("42501")), Some(Login::Denied));
    assert_eq!(classify(None, Some("53300")), None);
    assert_eq!(classify(None, None), None);
}
