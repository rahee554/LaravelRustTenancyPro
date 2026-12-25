//! `tenancy:server-distrust`: takes the trust back that `tenancy:server-trust` gave.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::registry::{failure, production_guard};
use crate::servers::ServerRegistry;

/// Take the trust back from a server. Its tenants are refused until it is trusted again.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-distrust")]
struct ServerDistrust {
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
impl ServerDistrust {
    async fn handle(
        self,
        registry: Inject<ServerRegistry>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        production_guard(self.force)?;
        if self.confirm.as_deref() != Some(self.name.as_str()) {
            return Err(laravel::Error::msg(
                "the tenants on this server stop at once: repeat its name with --confirm=<name>",
            ));
        }
        let changed = registry.distrust(&self.name).await.map_err(failure)?;
        console.line(if changed {
            format!(
                "Server `{0}` is not trusted any more; its tenants are refused from their next \
                 request or job on. To undo: tenancy:server-trust {0}",
                self.name
            )
        } else {
            format!("Server `{}` was not trusted; nothing changed", self.name)
        });
        Ok(())
    }
}

pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<ServerDistrust>();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use laravel::testing::MakesConsoleRequests;

    use super::*;
    use crate::servers::fake::{Fake, record};

    #[laravel::test]
    async fn trust_is_taken_back_only_when_confirmed_and_can_be_given_again() {
        let fake = Arc::new(Fake::default());
        let servers = fake.registry();
        let app = laravel::Application::configure()
            .replace_env(laravel::config::Env::from_iter([("APP_ENV", "production")]))
            .with_services(move |app: &mut Registrar| {
                super::super::registry::register(app);
                register(app);
                app.instance(servers);
            })
            .create();
        fake.push(record("eu", "db-eu"));
        fake.see(Some("sha256:a"));
        app.command("tenancy:server-trust eu")
            .await
            .assert_successful();
        let trusted = fake.records.lock().unwrap().clone();
        for refused in [
            "tenancy:server-distrust eu --force",
            "tenancy:server-distrust eu --confirm=us --force",
            "tenancy:server-distrust eu --confirm=eu",
            "tenancy:server-distrust us --confirm=us --force",
        ] {
            app.command(refused).await.assert_failed();
            assert_eq!(*fake.records.lock().unwrap(), trusted, "{refused}");
        }
        let distrust = "tenancy:server-distrust eu --confirm=eu --force";
        app.command(distrust)
            .await
            .assert_successful()
            .assert_output_contains("not trusted any more");
        app.command("tenancy:server-check eu").await.assert_failed();
        app.command(distrust)
            .await
            .assert_successful()
            .assert_output_contains("nothing changed");
        app.command("tenancy:server-trust eu")
            .await
            .assert_successful();
        app.command("tenancy:server-check eu")
            .await
            .assert_successful();
    }
}
