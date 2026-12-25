use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::files::{self, ITEMS, SESSIONS, State, WIRING, WIRING_STUB};
use super::*;

/// A made-up fresh application in the temp folder, removed when the test ends.
struct App(PathBuf);

impl App {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(format!("tp_install_{process}_{n}"));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]\n").unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        Self(dir)
    }

    fn states(&self) -> Vec<State> {
        files::plan(&self.0).iter().map(|f| f.state).collect()
    }

    fn install(&self) {
        for file in files::plan(&self.0) {
            files::write(&self.0, &file).unwrap();
        }
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_second_run_changes_nothing() {
    let app = App::new();
    assert_eq!(app.states(), [State::Missing; 3]);
    app.install();
    let first = [WIRING, SESSIONS, ITEMS].map(|path| app.read(path));
    assert_eq!(app.states(), [State::Same; 3]);
    app.install();
    assert_eq!([WIRING, SESSIONS, ITEMS].map(|path| app.read(path)), first);
    assert_eq!(app.read("src/main.rs"), "fn main() {}\n");
    assert!(!app.0.join(".env").exists());
}

#[test]
fn an_existing_file_is_never_overwritten() {
    let app = App::new();
    fs::write(app.0.join(WIRING), "mine").unwrap();
    assert_eq!(app.states()[0], State::Differs);
    app.install();
    assert_eq!(app.read(WIRING), "mine");
}

#[test]
fn an_own_tenancy_module_or_sessions_migration_is_respected() {
    let app = App::new();
    fs::create_dir_all(app.0.join("src/tenancy")).unwrap();
    let core = app.0.join("src/tenant_migrations/core");
    fs::create_dir_all(&core).unwrap();
    fs::write(core.join("2020_01_01_000000_create_sessions_table.rs"), "").unwrap();
    app.install();
    assert!(!app.0.join(WIRING).exists());
    assert!(!app.0.join(SESSIONS).exists());
    assert!(matches!(app.states()[0], State::Blocked(_)));
}

#[test]
fn every_engine_name_is_accepted_or_refused_by_name() {
    assert_eq!(engine("mysql"), Ok(Engine::MySql));
    assert_eq!(engine("mariadb"), Ok(Engine::MariaDb));
    for (name, said) in [
        ("sqlite", "SQLite"),
        ("postgres", "PostgreSQL"),
        ("postgresql", "PostgreSQL"),
        ("pgsql", "PostgreSQL"),
        ("oracle", "unknown --engine"),
        ("", "unknown --engine"),
    ] {
        let refused = engine(name).expect_err(name);
        assert!(refused.contains(said), "{name}: {refused}");
    }
}

#[test]
fn the_steps_follow_the_layout_and_the_engine() {
    let app = App::new();
    let main = steps::lines(&app.0, Engine::MySql).join("\n");
    assert!(main.contains("src/main.rs, add:") && main.contains("DATABASE_URL=mysql://"));
    fs::write(app.0.join("src/app.rs"), "").unwrap();
    let split = steps::lines(&app.0, Engine::MariaDb).join("\n");
    assert!(split.contains("src/app.rs, in configure()"));
    assert!(split.contains("DATABASE_URL=mariadb://"));
}

/// The written wiring is the one `tests/agent_setup_wiring.rs` compiles and boots, apart from the
/// migration folders and layout (spaces and trailing commas).
#[test]
fn the_written_wiring_is_the_compile_checked_one() {
    let squeeze = |text: &str| text.replace([' ', '\n', '\r', ','], "");
    let test = include_str!("../../../tests/agent_setup_wiring.rs").replace("\r\n", "\n");
    let module = test
        .split_once("mod tenancy {\n")
        .and_then(|(_, rest)| rest.split_once("\n}\n\nuse std::process::ExitCode;"))
        .map(|(module, _)| module)
        .expect("the module is in the test file")
        .replace(
            "tests/fixtures/setup_core_migrations",
            "src/tenant_migrations/core",
        )
        .replace(
            "tests/fixtures/inventory_migrations",
            "src/tenant_migrations/inventory",
        );
    let code = |text: &str| {
        let text = text.replace("\r\n", "\n");
        squeeze(&text[text.find("use std::error::Error;").expect("first use")..])
    };
    assert_eq!(code(WIRING_STUB), code(&module));
}

#[cfg(feature = "mysql")]
#[laravel::test]
async fn the_command_writes_nothing_on_a_dry_run_and_then_the_files() {
    use laravel::testing::MakesConsoleRequests;

    let dir = App::new();
    let base = dir.0.to_str().expect("a UTF-8 temp path").to_owned();
    let env: laravel::config::Env = [("APP_BASE_PATH", base)].into_iter().collect();
    let app = laravel::Application::configure()
        .replace_env(env)
        .with_services(register)
        .create();
    app.command("tenancy:install --dry-run")
        .await
        .assert_successful()
        .assert_output_contains("would create  src/tenancy.rs");
    assert!(!dir.0.join(WIRING).exists());
    app.command("tenancy:install --engine=sqlite")
        .await
        .assert_failed();
    assert!(!dir.0.join(WIRING).exists());
    app.command("tenancy:install")
        .await
        .assert_successful()
        .assert_output_contains("created       src/tenancy.rs");
    assert_eq!(dir.read(WIRING), WIRING_STUB);
}
