//! The guards, over every input, and the command's refusals through the console.

use laravel::testing::MakesConsoleRequests;

use super::*;

/// 5 actions x id or none x --all x 4 confirmations x --force x 3 environments.
#[test]
fn guards_hold_for_every_input() {
    let actions = [
        None,
        Some(Action::Create),
        Some(Action::Repair),
        Some(Action::Rotate),
        Some(Action::Retire),
    ];
    let confirms = [None, Some("acme"), Some("all"), Some("other")];
    let mut cases = 0;
    for action in actions {
        for id in [None, Some("acme")] {
            for all in [false, true] {
                for confirm in confirms {
                    for force in [false, true] {
                        for environment in ["local", "testing", "production"] {
                            cases += 1;
                            let got = guard(action, id, all, confirm, force, environment);
                            let one = id.is_some() != all;
                            let target = id.unwrap_or("all");
                            let expected = match action {
                                None => !(all && id.is_some()),
                                Some(Action::Create | Action::Repair) => one,
                                Some(Action::Rotate) => one && confirm == Some(target),
                                Some(Action::Retire) => {
                                    one && confirm == Some(target)
                                        && (force || environment != "production")
                                }
                            };
                            assert_eq!(
                                got.is_ok(),
                                expected,
                                "{action:?} {id:?} {all} {confirm:?} {force} {environment}"
                            );
                        }
                    }
                }
            }
        }
    }
    assert_eq!(cases, 480);
}

/// The same inputs: only `repair` of one tenant, confirmed by id and forced, may drop an account.
#[test]
fn only_a_confirmed_and_forced_repair_of_one_tenant_may_drop_the_previous_account() {
    let actions = [
        None,
        Some(Action::Create),
        Some(Action::Repair),
        Some(Action::Rotate),
        Some(Action::Retire),
    ];
    let confirms = [None, Some("acme"), Some("all"), Some("other")];
    let mut allowed = Vec::new();
    for action in actions {
        for id in [None, Some("acme")] {
            for all in [false, true] {
                for confirm in confirms {
                    for force in [false, true] {
                        if may_drop_previous(action, id, all, confirm, force) {
                            allowed.push((action, id, all, confirm, force));
                        }
                    }
                }
            }
        }
    }
    let only = (
        Some(Action::Repair),
        Some("acme"),
        false,
        Some("acme"),
        true,
    );
    assert_eq!(allowed, [only]);
}

#[laravel::test]
async fn without_a_backend_the_command_names_the_engines() {
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(|app: &mut Registrar| register(app))
        .create();
    app.command("tenant:db-users")
        .await
        .assert_failed()
        .assert_error_output_contains("PostgreSQL");
    app.command("tenant:db-users rotate acme")
        .await
        .assert_failed()
        .assert_error_output_contains("--confirm=acme");
}

/// Every configuration of engines: only an application with nothing but SQLite is told at once that
/// its tenants have no accounts.
#[laravel::test]
async fn only_an_application_with_sqlite_alone_is_refused_as_a_whole() {
    for engines in crate::middleware::test_support::every_configuration() {
        let sqlite_only = engines.kinds() == [ConnectionEngine::Sqlite];
        let app = laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(move |app: &mut Registrar| {
                register(app);
                app.instance(engines);
            })
            .create();
        let run = app.command("tenant:db-users").await;
        run.assert_failed();
        run.assert_error_output_contains(if sqlite_only {
            "have no database accounts"
        } else {
            "needs MySQL 8.0.21"
        });
    }
}
