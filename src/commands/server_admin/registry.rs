//! `tenancy:server-add`, `-trust`, `-check` and `-remove` over the
//! [`ServerRegistry`](crate::servers::ServerRegistry). Operator commands: the only way a server
//! is added.
//!
//! The password is never an argument: `--password-env` names the variable that holds it.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::servers::{ServerError, ServerRecord, ServerRegistry};

pub(super) fn failure(err: ServerError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// In production, replacing a trusted identity and removing a server also need `--force`.
pub(super) fn production_guard(force: bool) -> laravel::Result<()> {
    if !force && laravel::config().app.env.as_str() == "production" {
        return Err(laravel::Error::msg(
            "APP_ENV is production: add --force to do this",
        ));
    }
    Ok(())
}

/// Add a MySQL or MariaDB server, not trusted yet.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-add")]
struct ServerAdd {
    /// Your name for the server.
    name: String,
    /// `mysql` or `mariadb`.
    #[arg(long)]
    engine: String,
    /// `host[:port]`. The server's certificate must name this host.
    #[arg(long)]
    host: String,
    /// The admin user, who may create databases and users there.
    #[arg(long)]
    username: String,
    /// The environment variable with that user's password; starts with `TENANCY_PRO_SERVER_`.
    #[arg(long)]
    password_env: String,
    /// The certificate authority file that signed the server's certificate.
    #[arg(long)]
    ca_file: String,
}

#[laravel::console::command]
impl ServerAdd {
    async fn handle(
        self,
        registry: Inject<ServerRegistry>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let record = ServerRecord::new(
            &self.name,
            &self.engine,
            &self.host,
            &self.username,
            &self.password_env,
            &self.ca_file,
        )
        .map_err(failure)?;
        registry.add(&record).await.map_err(failure)?;
        console.line(format!(
            "Added server `{}` ({}) at {}, not trusted yet. Next: tenancy:server-trust {0}",
            record.name,
            record.engine.name(),
            record.address
        ));
        Ok(())
    }
}

/// Connect over verified TLS and trust the identity the server shows.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-trust")]
struct ServerTrust {
    /// The server's name.
    name: String,
    /// The name again, to replace a trusted identity that changed.
    #[arg(long)]
    confirm: Option<String>,
    /// Needed with `--confirm` in production.
    #[arg(long)]
    force: bool,
}

#[laravel::console::command]
impl ServerTrust {
    async fn handle(
        self,
        registry: Inject<ServerRegistry>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        if self.confirm.is_some() {
            production_guard(self.force)?;
        }
        let trusted = registry
            .trust(&self.name, self.confirm.as_deref())
            .await
            .map_err(failure)?;
        let what = if trusted.replaced {
            "Replaced the trusted identity of"
        } else {
            "Trusted"
        };
        console.line(format!(
            "{what} server `{}`: {}",
            self.name, trusted.fingerprint
        ));
        Ok(())
    }
}

/// Check that a server is trusted and still shows the trusted identity. Read only.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-check")]
struct ServerCheck {
    /// The server's name.
    name: String,
}

#[laravel::console::command]
impl ServerCheck {
    async fn handle(
        self,
        registry: Inject<ServerRegistry>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let record = registry.check(&self.name).await.map_err(failure)?;
        console.line(format!(
            "OK: server `{}` at {} answers with its trusted identity",
            record.name, record.address
        ));
        Ok(())
    }
}

/// Remove a server that holds no tenant.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-remove")]
struct ServerRemove {
    /// The server's name.
    name: String,
    /// Must equal the name exactly.
    #[arg(long)]
    confirm: Option<String>,
    /// Needed in production.
    #[arg(long)]
    force: bool,
}

#[laravel::console::command]
impl ServerRemove {
    async fn handle(
        self,
        registry: Inject<ServerRegistry>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        production_guard(self.force)?;
        registry
            .remove(&self.name, self.confirm.as_deref())
            .await
            .map_err(failure)?;
        console.line(format!("Removed server `{}`", self.name));
        Ok(())
    }
}

pub(super) fn register(app: &mut Registrar) {
    app.commands()
        .add::<ServerAdd>()
        .add::<ServerTrust>()
        .add::<ServerCheck>()
        .add::<ServerRemove>();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use laravel::testing::MakesConsoleRequests;

    use super::*;
    use crate::servers::fake::Fake;

    fn app(fake: &Arc<Fake>, env: &str) -> laravel::Application {
        let servers = fake.registry();
        laravel::Application::configure()
            .replace_env(laravel::config::Env::from_iter([("APP_ENV", env)]))
            .with_services(move |app: &mut Registrar| {
                register(app);
                app.instance(servers.clone());
            })
            .create()
    }

    const ADD: &str = "tenancy:server-add eu --engine=mariadb --host=db-eu --username=admin-user-x \
        --password-env=TENANCY_PRO_SERVER_EU_PASSWORD --ca-file=ca.crt";

    #[laravel::test]
    async fn add_trust_check_and_remove_through_the_console() {
        let fake = Arc::new(Fake::default());
        let app = app(&fake, "testing");
        app.command(ADD)
            .await
            .assert_successful()
            .assert_output_contains("not trusted yet")
            .assert_output_missing("admin-user-x");
        app.command("tenancy:server-check eu").await.assert_failed();
        fake.see(Some("sha256:a"));
        app.command("tenancy:server-trust eu")
            .await
            .assert_successful()
            .assert_output_contains("sha256:a");
        app.command("tenancy:server-check eu")
            .await
            .assert_successful();

        fake.see(Some("sha256:b"));
        app.command("tenancy:server-check eu").await.assert_failed();
        app.command("tenancy:server-trust eu").await.assert_failed();
        app.command("tenancy:server-trust eu --confirm=eu")
            .await
            .assert_successful();

        app.command("tenancy:server-remove eu")
            .await
            .assert_failed();
        app.command("tenancy:server-remove eu --confirm=eu")
            .await
            .assert_successful();
        assert!(fake.records.lock().unwrap().is_empty());
    }

    #[laravel::test]
    async fn replacing_an_identity_and_removing_need_force_in_production() {
        let fake = Arc::new(Fake::default());
        let app = app(&fake, "production");
        app.command(ADD).await.assert_successful();
        fake.see(Some("sha256:a"));
        app.command("tenancy:server-trust eu")
            .await
            .assert_successful();
        fake.see(Some("sha256:b"));
        for confirmed in [
            "tenancy:server-trust eu --confirm=eu",
            "tenancy:server-remove eu --confirm=eu",
        ] {
            let before = fake.records.lock().unwrap().clone();
            app.command(confirmed).await.assert_failed();
            assert_eq!(*fake.records.lock().unwrap(), before);
            let forced = format!("{confirmed} --force");
            app.command(&forced).await.assert_successful();
        }
        assert!(fake.records.lock().unwrap().is_empty());
    }

    #[laravel::test]
    async fn an_engine_that_cannot_be_registered_is_named() {
        let fake = Arc::new(Fake::default());
        let app = app(&fake, "testing");
        app.command(&ADD.replace("=mariadb", "=sqlite"))
            .await
            .assert_failed();
        assert!(fake.records.lock().unwrap().is_empty());
    }
}
