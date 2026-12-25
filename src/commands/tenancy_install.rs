//! `tenancy:install`: writes the setup files of `docs/AGENT-SETUP.md` that do not exist yet and
//! prints the lines to add to the files that do.
//!
//! It only ever creates files. It opens no database, and it neither reads nor writes `.env`.

use laravel::console::{Console, clap};
use laravel::container::Registrar;

mod files;
mod steps;

use files::State;

/// Which tenant databases the written code is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    MySql,
    MariaDb,
    Sqlite,
    Postgres,
}

impl Engine {
    /// The feature of this crate that the written code needs, and whether it is on.
    const fn feature(self) -> (&'static str, bool) {
        match self {
            Self::MySql | Self::MariaDb => ("mysql", cfg!(feature = "mysql")),
            Self::Sqlite => ("sqlite", cfg!(feature = "sqlite")),
            Self::Postgres => ("postgres", cfg!(feature = "postgres")),
        }
    }
}

/// Another name is refused before anything is written.
fn engine(name: &str) -> Result<Engine, String> {
    match name {
        "mysql" => Ok(Engine::MySql),
        "mariadb" => Ok(Engine::MariaDb),
        "sqlite" => Ok(Engine::Sqlite),
        "postgres" | "postgresql" | "pgsql" => Ok(Engine::Postgres),
        _ => Err("unknown --engine: use mysql, mariadb, postgres or sqlite".to_owned()),
    }
}

/// Set up tenancy in this application. Creates new files only and prints the rest.
#[derive(clap::Parser)]
#[command(name = "tenancy:install")]
struct TenancyInstall {
    /// The tenant databases: mysql, mariadb, postgres or sqlite.
    #[arg(long, default_value = "mysql")]
    engine: String,
    /// Show what would be written and write nothing.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl TenancyInstall {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let engine = engine(&self.engine).map_err(laravel::Error::msg)?;
        let (feature, on) = engine.feature();
        if !on {
            return Err(laravel::Error::msg(format!(
                "tenancy:install writes code that needs this crate's `{feature}` feature: add \
                 features = [\"{feature}\"] to the dependency and run it again"
            )));
        }
        let base = laravel::config().app.base_path.clone();
        if !base.join("Cargo.toml").is_file() || !base.join("src").is_dir() {
            return Err(laravel::Error::msg(
                "run tenancy:install from the application's root (no Cargo.toml and src/ found; \
                 set APP_BASE_PATH)",
            ));
        }
        let mut blocked = false;
        for file in files::plan(&base, engine) {
            let state = if self.dry_run {
                file.state
            } else {
                files::write(&base, &file).map_err(|kind| {
                    laravel::Error::msg(format!("cannot write {}: {kind}", file.path))
                })?
            };
            blocked |= matches!(state, State::Blocked(_));
            console.line(files::line(file.path, state, self.dry_run));
        }
        for line in steps::lines(&base, engine) {
            console.line(line);
        }
        Ok(u8::from(blocked))
    }
}

/// Registers `tenancy:install`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<TenancyInstall>();
}

#[cfg(test)]
mod tests;
