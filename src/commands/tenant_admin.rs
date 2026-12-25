//! Console commands `tenant:create`, `tenant:list`, `tenant:show` and
//! `tenant:migrate-status`. `tenant:drop` is in [`super::tenant_drop`], the scheduled deletion
//! commands are in [`super::tenant_delete`].
//!
//! The application registers a [`TenantAdmin`] with `Registrar::instance_as::<dyn TenantAdmin>`.
//! Without one a command fails and writes nothing. `tenant:create` reads the password of
//! `--username` from `--password-file` so it never appears in argv or the shell history; without
//! both it uses the default (or a generated limited) user.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::TenancyBackend;
use crate::ops::admin::{self, AdminError, TenantAdmin, list_tenants, show_tenant};
use crate::ops::new_tenant::{self, NewTenantError, Order};
use crate::ops::tenant_start;
use crate::secret::Secret;

fn failure(err: AdminError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// The error plus a next-step line, only when the application port failed (a refusal needs none).
/// The hint holds the tenant id and command names, never a credential.
fn failure_with_hint(err: AdminError, hint: String) -> laravel::Error {
    if matches!(
        err,
        AdminError::Backend(_) | AdminError::CreateFailed { .. }
    ) {
        laravel::Error::msg(format!(
            "{err}
{hint}"
        ))
    } else {
        failure(err)
    }
}

/// Register a tenant (status inactive) and provision its database (ADR-0008 order).
#[derive(clap::Parser)]
#[command(name = "tenant:create")]
struct TenantCreate {
    /// The new tenant id: lowercase letters, digits, `_` and `-`.
    id: String,
    /// The tenant's first domain.
    #[arg(long)]
    domain: String,
    /// The tenant's own database name. It must not be the central database. Without it a
    /// pre-created database is used when one is ready, else `tenant_<id>`.
    #[arg(long)]
    database: Option<String>,
    /// Database host. Defaults to the application's.
    #[arg(long)]
    host: Option<String>,
    /// A registered server to place the tenant on. It must be trusted and show its trusted
    /// identity now.
    #[arg(long, conflicts_with = "host")]
    server: Option<String>,
    /// Database user. Defaults to the application's (or, when enabled, a generated limited
    /// user). Needs `--password-file`.
    #[arg(long)]
    username: Option<String>,
    /// File that holds the password of `--username`. It stays out of argv and the shell history.
    /// Required with `--username`, refused without it.
    #[arg(long)]
    password_file: Option<String>,
    /// The type of tenant, from the application's module file. The tenant gets the modules of its
    /// type. Without it the modules ticked for a new tenant.
    #[arg(long = "type")]
    tenant_type: Option<String>,
}

/// The password for `--username`: read from `--password-file` when both are given, empty when
/// neither is. Half a pair is refused before anything is read or written (review M6).
fn credentials(username: Option<&str>, password_file: Option<&str>) -> laravel::Result<Secret> {
    match (username.filter(|u| !u.is_empty()), password_file) {
        (Some(_), Some(path)) => read_password(path),
        (None, None) => Ok(Secret::new("")),
        (Some(_), None) => Err(laravel::Error::msg("--username needs --password-file")),
        (None, Some(_)) => Err(laravel::Error::msg(
            "--password-file is only used with --username; leave both out to use the default user",
        )),
    }
}

fn read_password(path: &str) -> laravel::Result<Secret> {
    let text = std::fs::read_to_string(path)
        .map_err(|_| laravel::Error::msg("cannot read the --password-file"))?;
    let password = text.trim_end_matches(['\r', '\n']);
    if password.is_empty() {
        return Err(laravel::Error::msg("the --password-file is empty"));
    }
    Ok(Secret::new(password))
}

#[laravel::console::command]
impl TenantCreate {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        // First: with a wrong type nothing is created.
        if let Some(key) = &self.tenant_type {
            tenant_start::known_type(key)
                .await
                .map_err(laravel::Error::msg)?;
        }
        let password = credentials(self.username.as_deref(), self.password_file.as_deref())?;
        let order = Order {
            id: &self.id,
            domain: &self.domain,
            database: self.database.as_deref(),
            host: self.host.clone(),
            server: self.server.as_deref(),
            username: self.username.clone(),
            password,
        };
        let created = new_tenant::create(&*admin, order, &())
            .await
            .map_err(|e| match e {
                NewTenantError::Server(reason) => laravel::Error::msg(reason),
                NewTenantError::Create(e) => failure_with_hint(e, new_tenant::next_step(&self.id)),
            })?;
        console.line(format!("Created tenant: {} (status inactive)", created.id));
        if self.database.is_none() {
            let from = if created.pre_created {
                " (pre-created)"
            } else {
                ""
            };
            console.line(format!("Database: {}{from}", created.database.as_str()));
        }
        let kind = self.tenant_type.as_deref();
        let modules = tenant_start::start_typed(&created.id, kind, None, "console")
            .await
            .map_err(laravel::Error::msg)?;
        if !modules.is_empty() {
            console.line(format!("Modules: {}", modules.join(", ")));
        }
        Ok(())
    }
}

/// List every tenant. Read only.
#[derive(clap::Parser)]
#[command(name = "tenant:list")]
struct TenantList {}

#[laravel::console::command]
impl TenantList {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        for t in list_tenants(&*admin).await.map_err(failure)? {
            console.line(format!(
                "{}\t{}\t{}",
                t.id,
                admin::status_name(t.status),
                t.domains.join(",")
            ));
        }
        Ok(())
    }
}

/// Show one tenant. Never prints credentials.
#[derive(clap::Parser)]
#[command(name = "tenant:show")]
struct TenantShow {
    /// The tenant id.
    id: String,
}

#[laravel::console::command]
impl TenantShow {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let tenant = show_tenant(&*admin, &self.id).await.map_err(failure)?;
        for line in admin::summary_lines(&tenant) {
            console.line(line);
        }
        Ok(())
    }
}

/// Report pending migrations and seeders per tenant. Read only.
#[derive(clap::Parser)]
#[command(name = "tenant:migrate-status")]
struct TenantMigrateStatus {
    /// Report only this tenant. Without it, every tenant.
    id: Option<String>,
}

#[laravel::console::command]
impl TenantMigrateStatus {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let entries = admin::migrate_status(&*backend, self.id.as_deref())
            .await
            .map_err(failure)?;
        for entry in entries {
            for line in entry.lines() {
                console.line(line);
            }
        }
        Ok(())
    }
}

/// Registers these tenant admin commands.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<TenantCreate>()
        .add::<TenantList>()
        .add::<TenantShow>()
        .add::<TenantMigrateStatus>();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review M6: `--password-file` is optional, required with `--username` and refused without.
    #[test]
    fn a_password_file_goes_with_a_username_or_not_at_all() {
        assert_eq!(credentials(None, None).unwrap().expose(), "");
        assert_eq!(
            credentials(Some(""), None).unwrap().expose(),
            "",
            "an empty user is no user"
        );
        let err = credentials(Some("ops"), None).unwrap_err().to_string();
        assert!(err.contains("--password-file"), "{err}");
        let err = credentials(None, Some("pw.txt")).unwrap_err().to_string();
        assert!(err.contains("--username"), "{err}");
        let file = std::env::temp_dir().join(format!("tp-m6-{}.pw", std::process::id()));
        std::fs::write(&file, "s3cret\n").unwrap();
        let path = file.display().to_string();
        assert_eq!(
            credentials(Some("ops"), Some(&path)).unwrap().expose(),
            "s3cret"
        );
        let _ = std::fs::remove_file(&file);
        assert!(
            credentials(Some("ops"), Some(&path)).is_err(),
            "a missing file is an error"
        );
    }
}
