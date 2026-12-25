use std::sync::Arc;

use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::backend::{BackendResult, BoxFuture};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantDatabase, TenantId};

const PASSWORD: &str = "pw-must-never-print";

/// Tenants with full database settings, password included, as an application holds them. The
/// port hands out only the host.
struct Fake {
    default: String,
    admin: Result<String, String>,
    tenants: Vec<(TenantId, TenantDatabase)>,
    answers: bool,
    /// The text of the error the ping and the placements fail with.
    error: String,
    placements_fail: bool,
}

fn tenant(id: &str, host: &str) -> (TenantId, TenantDatabase) {
    let db = TenantDatabase {
        host: host.to_owned(),
        name: DatabaseName::new(format!("tenant_{id}")).unwrap(),
        username: "app".to_owned(),
        password: Secret::new(PASSWORD),
        engine: None,
    };
    (TenantId::new(id).unwrap(), db)
}

fn fake() -> Fake {
    Fake {
        default: "db.internal".to_owned(),
        admin: Ok("db.internal".to_owned()),
        tenants: vec![tenant("acme", "db.internal"), tenant("beta", "db-2:3307")],
        answers: true,
        error: "no answer".to_owned(),
        placements_fail: false,
    }
}

impl ServerDirectory for Fake {
    fn default_server(&self) -> String {
        self.default.clone()
    }

    fn admin_server(&self) -> BackendResult<String> {
        self.admin.clone().map_err(BackendError::new)
    }

    fn placements(&self) -> BoxFuture<'_, BackendResult<Vec<TenantPlacement>>> {
        Box::pin(async move {
            if self.placements_fail {
                return Err(BackendError::new(self.error.clone()));
            }
            Ok(self
                .tenants
                .iter()
                .map(|(id, db)| TenantPlacement {
                    tenant: id.clone(),
                    server: db.host.clone(),
                })
                .collect())
        })
    }

    fn ping_admin(&self) -> BoxFuture<'_, BackendResult<()>> {
        Box::pin(async move {
            if self.answers {
                Ok(())
            } else {
                Err(BackendError::new(self.error.clone()))
            }
        })
    }
}

fn app(directory: Fake) -> laravel::Application {
    let directory = Arc::new(directory);
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            register(app);
            app.instance_as::<dyn ServerDirectory>(directory.clone());
        })
        .create()
}

#[laravel::test]
async fn the_server_commands_are_in_the_framework_command_list() {
    let app = app(fake());
    let definition = app.scope(async || laravel::console::commands()).await;
    for name in [
        "tenancy:server-list",
        "tenancy:server-show",
        "tenancy:server-status",
    ] {
        assert!(definition.find_subcommand(name).is_some(), "{name}");
    }
}

#[laravel::test]
async fn list_prints_one_line_per_server() {
    app(fake())
        .command("tenancy:server-list")
        .await
        .assert_successful()
        .assert_output_contains("db-2:3307\ttenants only\t1 tenant(s)")
        .assert_output_contains("db.internal\tdefault, admin\t1 tenant(s)");
}

#[laravel::test]
async fn show_prints_one_server_and_fails_for_an_unknown_one() {
    let app = app(fake());
    app.command("tenancy:server-show DB-2:3307")
        .await
        .assert_successful()
        .assert_output_contains("Server: db-2:3307")
        .assert_output_contains("Admin server: no")
        .assert_output_contains("Tenant ids: beta");
    app.command("tenancy:server-show nowhere")
        .await
        .assert_failed();
}

#[laravel::test]
async fn status_exits_zero_with_warnings_and_one_on_a_failed_check() {
    app(fake())
        .command("tenancy:server-status")
        .await
        .assert_exit_code(0)
        .assert_output_contains("OK: the admin connection answers")
        .assert_output_contains("WARN: `db-2:3307`");
    let mut down = fake();
    down.answers = false;
    app(down)
        .command("tenancy:server-status")
        .await
        .assert_exit_code(1)
        .assert_output_contains("FAIL: the admin connection: the backend reported an error");
    let mut unknown = fake();
    unknown.admin = Err("socket".to_owned());
    app(unknown)
        .command("tenancy:server-status")
        .await
        .assert_exit_code(1)
        .assert_output_contains("cannot be determined: the backend reported an error");
}

const COMMANDS: [&str; 4] = [
    "tenancy:server-list",
    "tenancy:server-show db.internal",
    "tenancy:server-show db-2:3307",
    "tenancy:server-status",
];

/// Runs every command against `directory`: none may print the sentinel. Returns the app.
async fn run_all_clean(directory: Fake) -> laravel::Application {
    let application = app(directory);
    for command in COMMANDS {
        let run = application.command(command).await;
        assert!(!run.output().contains(PASSWORD), "{command}");
        assert!(!run.error_output().contains(PASSWORD), "{command}");
    }
    application
}

/// Acceptance: no server command prints a credential, on success or on failure. Each case plants
/// the sentinel where a leak could come from: a stored host holding `user:password@host`, and the
/// text of a backend error (ping, admin server, placements).
#[laravel::test]
async fn no_server_command_prints_a_credential() {
    // A stored host holding a credential is invalid: reported by tenant id only.
    let mut leaky = fake();
    leaky
        .tenants
        .push(tenant("leaky", &format!("app:{PASSWORD}@db-9")));
    let application = run_all_clean(leaky).await;
    application
        .command("tenancy:server-list")
        .await
        .assert_successful()
        .assert_output_contains("db.internal\tdefault, admin\t1 tenant(s)")
        .assert_output_contains("Tenants with an invalid stored server: leaky");
    application
        .command("tenancy:server-status")
        .await
        .assert_exit_code(1)
        .assert_output_contains("FAIL: tenant(s) with an invalid stored server: leaky");

    // A backend error whose text holds the sentinel is withheld, never printed.
    let mut down = fake();
    down.answers = false;
    down.error = format!("access denied for app using password {PASSWORD}");
    run_all_clean(down)
        .await
        .command("tenancy:server-status")
        .await
        .assert_exit_code(1)
        .assert_output_contains("FAIL: the admin connection: the backend reported an error");
    let mut unknown = fake();
    unknown.admin = Err(format!("cannot connect: {PASSWORD}"));
    run_all_clean(unknown)
        .await
        .command("tenancy:server-list")
        .await
        .assert_output_contains("Admin server: unknown (the backend reported an error");
    let mut broken = fake();
    broken.placements_fail = true;
    broken.error = format!("reading failed: {PASSWORD}");
    run_all_clean(broken)
        .await
        .command("tenancy:server-list")
        .await
        .assert_failed();
}
