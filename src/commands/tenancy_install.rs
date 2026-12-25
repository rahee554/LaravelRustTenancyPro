//! `tenancy:install`: writes the setup files of `docs/AGENT-SETUP.md` that do not exist yet and
//! prints the lines to add to the files that do.
//!
//! It only ever creates files. It opens no database, and it neither reads nor writes `.env`.

use laravel::console::{Console, clap};
use laravel::container::Registrar;

mod files;
mod steps;

use files::State;

/// Which tenant servers the written code is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    MySql,
    MariaDb,
}

/// An engine without a ready-made backend is refused by name, before anything is written.
fn engine(name: &str) -> Result<Engine, String> {
    let without_backend = match name {
        "mysql" => return Ok(Engine::MySql),
        "mariadb" => return Ok(Engine::MariaDb),
        "sqlite" => "SQLite",
        "postgres" | "postgresql" | "pgsql" => "PostgreSQL",
        _ => return Err("unknown --engine: use mysql or mariadb".to_owned()),
    };
    Err(format!(
        "tenancy:install does not set up {without_backend} tenants: the crate has no ready-made \
         backend (TenancyBackend, TenantAdmin) for them. Nothing was written. Use --engine=mysql \
         or --engine=mariadb, or write your own ports (docs/AGENT-SETUP.md, section 11)."
    ))
}

/// Set up tenancy in this application. Creates new files only and prints the rest.
#[derive(clap::Parser)]
#[command(name = "tenancy:install")]
struct TenancyInstall {
    /// The tenant database server: mysql or mariadb.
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
        if !cfg!(feature = "mysql") {
            return Err(laravel::Error::msg(
                "tenancy:install writes code that needs this crate's `mysql` feature: add \
                 features = [\"mysql\"] to the dependency and run it again",
            ));
        }
        let base = laravel::config().app.base_path.clone();
        if !base.join("Cargo.toml").is_file() || !base.join("src").is_dir() {
            return Err(laravel::Error::msg(
                "run tenancy:install from the application's root (no Cargo.toml and src/ found; \
                 set APP_BASE_PATH)",
            ));
        }
        let mut blocked = false;
        for file in files::plan(&base) {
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
