//! The tenants of the live PostgreSQL backup test.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use laravel::db::Connection;
use laravel_rust_tenancy_pro::ops::backup::{
    BackupError, BackupLocation, BackupReport, BackupSettings, StopFlag, SystemRunner,
};
use laravel_rust_tenancy_pro::ops::restore::RestoreRequest;
use laravel_rust_tenancy_pro::ops::tenant_backup::{BackupEngine, TenantBackups};
use laravel_rust_tenancy_pro::postgres::{
    PgBackup, PgRoleSettings, PostgresConnectionSettings, PostgresDatabaseManager,
};
use laravel_rust_tenancy_pro::{
    ConnectionSettings, DatabaseName, Secret, TenantDatabase, TenantStatus,
};

use crate::backup_common::{Admin, Backend, Connections, dir};
use crate::support::{ADMIN, Server, connection, register, run, text};

pub const OLD: &str = "old,older";
pub const NEW: &str = "new";
/// How many schemas hold data that a restore moved aside.
pub const KEPT: &str =
    "SELECT count(*) FROM pg_namespace WHERE nspname = 'tenancy_pro_before_restore'";
const OWNER: &str = "tp_bk_owner";
pub const LOGIN_C: &str = "tp_bk_c_login";
/// Letters and digits only. For roles that live as long as the test.
const OWNER_PW: &str = "tpBkOwnerThrowAway1";
pub const LOGIN_PW: &str = "tpBkLoginThrowAway1";

pub struct World {
    pub server: Server,
    pub dir: PathBuf,
    /// Login and password per tenant.
    logins: Mutex<Vec<(&'static str, String, Secret)>>,
}

impl World {
    pub fn new(url: &str) -> Self {
        Self {
            server: Server::parse(url).unwrap(),
            dir: dir("pg-live"),
            logins: Mutex::default(),
        }
    }

    pub fn admin(&self) -> Result<Connection, String> {
        connection(ADMIN)
    }

    /// Drops everything the test makes.
    pub async fn reset(&self) {
        let admin = self.admin().unwrap();
        for db in ["tp_bk_a", "tp_bk_b", "tp_bk_c"] {
            let sql = format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)");
            run(&admin, &sql).await.unwrap();
        }
        for role in ["tr_tp_bk_a", "tr_tp_bk_b", LOGIN_C, OWNER] {
            run(&admin, &format!("DROP ROLE IF EXISTS {role}"))
                .await
                .unwrap();
        }
    }

    /// Two tenants made with the crate's own functions by a login that is no superuser, and one
    /// whose login owns its database.
    pub async fn prepare(&self) -> Result<(), String> {
        let admin = self.admin()?;
        run(
            &admin,
            &format!("CREATE ROLE {OWNER} LOGIN CREATEDB CREATEROLE PASSWORD '{OWNER_PW}'"),
        )
        .await?;
        run(
            &admin,
            &format!("CREATE ROLE {LOGIN_C} LOGIN PASSWORD '{LOGIN_PW}'"),
        )
        .await?;
        run(&admin, &format!("CREATE DATABASE tp_bk_c OWNER {LOGIN_C}")).await?;
        let login = (LOGIN_C.to_owned(), Secret::new(LOGIN_PW));
        self.logins.lock().unwrap().push(("c", login.0, login.1));

        let central = self.server.url_as(OWNER, OWNER_PW, &self.server.database);
        let manager = PostgresDatabaseManager::new(register("tp_bk_owner", central)?, "tp_bk_")
            .map_err(|e| e.to_string())?;
        for (id, db) in [("a", "tp_bk_a"), ("b", "tp_bk_b")] {
            manager.create(db).await.map_err(|e| e.to_string())?;
            let url = self.server.url_as(OWNER, OWNER_PW, db);
            let on = register(&format!("tp_bk_owner_{id}"), url)?;
            let role = manager
                .create_tenant_role(db, &on, &PgRoleSettings::default())
                .await
                .map_err(|e| e.to_string())?;
            let login = (id, role.role.as_str().to_owned(), role.password.clone());
            self.logins.lock().unwrap().push(login);
        }
        for id in ["a", "b", "c"] {
            let db = self.database(id);
            let url = self
                .server
                .url_as(&db.username, db.password.expose(), db.name.as_str());
            register(&format!("tp_bk_tenant_{id}"), url)?;
            let by = if id == "c" {
                self.tenant(id)?
            } else {
                self.owner_on(id)?
            };
            for sql in [
                "CREATE EXTENSION citext",
                "CREATE TABLE notes (id serial PRIMARY KEY, body citext NOT NULL)",
                "CREATE TABLE children (note int REFERENCES notes (id) ON DELETE CASCADE)",
                "CREATE INDEX notes_body ON notes (body)",
            ] {
                run(&by, sql).await?;
            }
        }
        Ok(())
    }

    /// The owner's connection on the database of `id`.
    pub fn owner_on(&self, id: &str) -> Result<Connection, String> {
        connection(&format!("tp_bk_owner_{id}"))
    }

    /// The tenant's own connection.
    pub fn tenant(&self, id: &str) -> Result<Connection, String> {
        connection(&format!("tp_bk_tenant_{id}"))
    }

    pub fn database(&self, id: &str) -> TenantDatabase {
        let logins = self.logins.lock().unwrap();
        let (_, user, password) = logins.iter().find(|(of, ..)| *of == id).unwrap();
        TenantDatabase::new(
            self.server.endpoint.clone(),
            DatabaseName::new(format!("tp_bk_{id}")).unwrap(),
            user.clone(),
            password.clone(),
        )
    }

    /// Replaces the notes of `id` with the comma-separated `bodies`, each with a child row.
    pub async fn write(&self, id: &str, bodies: &str) -> Result<(), String> {
        let conn = self.tenant(id)?;
        run(&conn, "DELETE FROM notes").await?;
        for body in bodies.split(',') {
            run(
                &conn,
                &format!("INSERT INTO notes (body) VALUES ('{body}')"),
            )
            .await?;
        }
        run(&conn, "INSERT INTO children SELECT id FROM notes").await
    }

    pub async fn read(&self, id: &str) -> Result<String, String> {
        let sql = "SELECT string_agg(n.body::text, ',' ORDER BY n.id) FROM notes n \
                   JOIN children c ON c.note = n.id";
        text(&self.tenant(id)?, sql).await
    }

    fn engine(&self, id: &str) -> BackupEngine {
        let wait = Duration::from_secs(10);
        let settings = PostgresConnectionSettings::new(ConnectionSettings {
            acquire_timeout: wait.into(),
            idle_timeout: wait.into(),
        });
        let mut pg = PgBackup::new(settings.with_ssl_mode(self.server.ssl_mode));
        if let Ok(program) = std::env::var("TENANCY_PRO_PG_DUMP") {
            pg.dump_program = program;
        }
        if let Ok(program) = std::env::var("TENANCY_PRO_PG_RESTORE") {
            pg.restore_program = program;
        }
        if id != "c" {
            pg = pg.with_owner(OWNER, Secret::new(OWNER_PW));
        }
        BackupEngine::Postgres(pg)
    }

    /// `work` with everything `tenant:backup` and `tenant:restore` have for tenant `id`.
    pub async fn run<T>(
        &self,
        id: &'static str,
        db: TenantDatabase,
        settings: BackupSettings,
        work: impl AsyncFnOnce(TenantBackups<'_>) -> T,
    ) -> T {
        work(TenantBackups {
            backend: &Backend(vec!["a", "b", "c"]),
            connections: &Connections([(id, db)].into()),
            runner: &SystemRunner,
            engine: &self.engine(id),
            location: &BackupLocation::Directory(self.dir.clone()),
            settings: &settings,
            stop: StopFlag::default(),
        })
        .await
    }

    /// The name of the backup file.
    pub async fn backup(&self, id: &'static str, at: u64) -> Result<String, BackupError> {
        let file = |report: BackupReport| {
            report
                .file
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        };
        let settings = BackupSettings::new("unused");
        self.run(id, self.database(id), settings, async |b| {
            b.backup(id, at).await
        })
        .await
        .map(file)
    }

    pub async fn backup_with_password(
        &self,
        id: &'static str,
        password: &str,
    ) -> Result<BackupReport, BackupError> {
        let mut db = self.database(id);
        db.password = Secret::new(password);
        let settings = BackupSettings::new("unused");
        self.run(id, db, settings, async |b| b.backup(id, 999).await)
            .await
    }

    async fn restore_from(
        &self,
        id: &'static str,
        db: TenantDatabase,
        file: &str,
        force: bool,
        settings: BackupSettings,
    ) -> Result<(), BackupError> {
        let database = format!("tp_bk_{id}");
        let admin = Admin::with(&[(id, &database, TenantStatus::Suspended)]);
        let request = RestoreRequest::new(id, file)
            .confirmed(id)
            .forced(force)
            .backup(None);
        self.run(id, db, settings, async |b| {
            b.restore(&admin, &request).await
        })
        .await
        .map(drop)
    }

    pub async fn restore(
        &self,
        id: &'static str,
        file: &str,
        force: bool,
    ) -> Result<(), BackupError> {
        let settings = BackupSettings::new("unused");
        self.restore_from(id, self.database(id), file, force, settings)
            .await
    }

    pub async fn restore_with_routines(
        &self,
        id: &'static str,
        file: &str,
        force: bool,
    ) -> Result<(), BackupError> {
        let mut settings = BackupSettings::new("unused");
        settings.routines = true;
        self.restore_from(id, self.database(id), file, force, settings)
            .await
    }

    pub async fn restore_within(
        &self,
        id: &'static str,
        file: &str,
        limit: Duration,
    ) -> Result<(), BackupError> {
        let mut settings = BackupSettings::new("unused");
        settings.timeout = limit;
        self.restore_from(id, self.database(id), file, true, settings)
            .await
    }

    /// With the server's superuser as the tenant's login.
    pub async fn restore_as_superuser(
        &self,
        id: &'static str,
        file: &str,
    ) -> Result<(), BackupError> {
        let mut db = self.database(id);
        db.username = self.server.user();
        db.password = Secret::new(self.server.password.clone());
        let settings = BackupSettings::new("unused");
        self.restore_from(id, db, file, true, settings).await
    }
}
