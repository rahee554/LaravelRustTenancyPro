//! Console commands `tenant:pending-create`, `-list`, `-migrate` and `-clear` over
//! [`crate::pending`].
//!
//! The application registers a [`PendingPool`] with `Registrar::instance` (`MysqlTenancy` does).
//! Without one each command fails and changes nothing.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar, resolve};

use crate::backend::BackendError;
use crate::pending::{self, PendingPool};

/// What `--confirm` of `tenant:pending-clear` must say.
const CONFIRM: &str = "pending";

fn failure(err: BackendError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

async fn pool() -> laravel::Result<Inject<PendingPool>> {
    resolve::<PendingPool>().await.map_err(|_| {
        laravel::Error::msg(
            "no pre-created database pool is registered: the crate has one for MySQL and MariaDB \
             (MysqlTenancy); PostgreSQL and SQLite are not supported",
        )
    })
}

/// Fill the pool with ready, migrated, empty databases. Safe to run from the scheduler.
#[derive(clap::Parser)]
#[command(name = "tenant:pending-create")]
struct PendingCreate {
    /// How many current databases should be ready afterwards.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u16).range(1..=100))]
    count: u16,
}

#[laravel::console::command]
impl PendingCreate {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let pool = pool().await?;
        let report = pending::fill(&pool, usize::from(self.count))
            .await
            .map_err(failure)?;
        for name in &report.migrated {
            console.line(format!("Migrated: {}", name.as_str()));
        }
        for name in &report.built {
            console.line(format!("Created: {}", name.as_str()));
        }
        console.line(format!("Ready: {}", report.ready));
        Ok(())
    }
}

/// List the pre-created databases. Read only.
#[derive(clap::Parser)]
#[command(name = "tenant:pending-list")]
struct PendingList {}

#[laravel::console::command]
impl PendingList {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let pool = pool().await?;
        let lines = pending::list_lines(&pool).await.map_err(failure)?;
        if lines.is_empty() {
            console.line("No pre-created databases.");
        }
        for line in lines {
            console.line(line);
        }
        Ok(())
    }
}

/// Run new migrations on the ready pre-created databases.
#[derive(clap::Parser)]
#[command(name = "tenant:pending-migrate")]
struct PendingMigrate {}

#[laravel::console::command]
impl PendingMigrate {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let pool = pool().await?;
        let report = pending::migrate(&pool).await.map_err(failure)?;
        for name in &report.migrated {
            console.line(format!("Migrated: {}", name.as_str()));
        }
        for (name, why) in &report.failed {
            console.line(format!("Failed: {}: {why}", name.as_str()));
        }
        if !report.failed.is_empty() {
            return Err(laravel::Error::msg(format!(
                "{} database(s) could not be migrated",
                report.failed.len()
            )));
        }
        console.line(format!("Migrated {} database(s).", report.migrated.len()));
        Ok(())
    }
}

/// Drop every pre-created database. No tenant's database is touched.
#[derive(clap::Parser)]
#[command(name = "tenant:pending-clear")]
struct PendingClear {
    /// Must be exactly `pending`.
    #[arg(long)]
    confirm: Option<String>,
    /// Also needed when the application runs in production.
    #[arg(long)]
    force: bool,
}

/// Refuses before anything is read or written.
fn allowed(confirm: Option<&str>, production: bool, force: bool) -> Result<(), String> {
    if confirm != Some(CONFIRM) {
        return Err(format!("refusing: pass --confirm={CONFIRM}"));
    }
    if production && !force {
        return Err("refusing in production: add --force".to_owned());
    }
    Ok(())
}

#[laravel::console::command]
impl PendingClear {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let production = laravel::config().app.env.is_production();
        allowed(self.confirm.as_deref(), production, self.force).map_err(laravel::Error::msg)?;
        let pool = pool().await?;
        let report = pending::clear(&pool).await.map_err(failure)?;
        for name in &report.removed {
            console.line(format!("Removed: {}", name.as_str()));
        }
        for (name, why) in &report.kept {
            console.line(format!("Kept: {}: {why}", name.as_str()));
        }
        for (name, why) in &report.failed {
            console.line(format!("Failed: {}: {why}", name.as_str()));
        }
        if !report.failed.is_empty() {
            return Err(laravel::Error::msg(format!(
                "{} database(s) could not be removed; run the command again",
                report.failed.len()
            )));
        }
        console.line(format!("Removed {} database(s).", report.removed.len()));
        Ok(())
    }
}

/// Registers the four `tenant:pending-*` commands.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<PendingCreate>()
        .add::<PendingList>()
        .add::<PendingMigrate>()
        .add::<PendingClear>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_needs_the_exact_word_and_force_in_production_for_every_input() {
        let words = [
            None,
            Some(""),
            Some("Pending"),
            Some("acme"),
            Some("pending"),
        ];
        for confirm in words {
            for production in [false, true] {
                for force in [false, true] {
                    let ok = confirm == Some("pending") && (!production || force);
                    assert_eq!(
                        allowed(confirm, production, force).is_ok(),
                        ok,
                        "{confirm:?} {production} {force}"
                    );
                }
            }
        }
    }
}
