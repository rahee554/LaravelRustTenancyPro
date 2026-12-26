//! Console commands `tenant:convert` and `tenant:discard-old`, over [`crate::moves`].
//!
//! Ctrl-C, SIGTERM and SIGHUP stop a move: before the switch what it made is removed and the
//! tenant stays where it was; after the switch the move is finished.

use std::future::Future;
use std::time::Duration;

use laravel::console::{Console, clap};
use laravel::container::Registrar;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::backup::stop_on_signal;
use crate::moves::{self, Control, MoveError, MoveOptions, MoveProgress, TransferProgress};
use crate::pool::ConnectionEngine;
use crate::tenant::TenantId;

pub(super) fn failure(error: MoveError) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}

pub(super) fn tenant(id: &str) -> laravel::Result<TenantId> {
    TenantId::new(id).map_err(|error| laravel::Error::msg(error.to_string()))
}

/// The line for `progress`. Of a long table every ten thousandth row is told.
fn line(progress: &MoveProgress) -> Option<String> {
    let rows = |what: &str, table: &str, rows: u64, of: Option<u64>| {
        let last = of.is_none_or(|of| of == rows);
        let shown = rows > 0 && (rows.is_multiple_of(10_000) || (last && of.is_some()));
        let of = of.map_or_else(String::new, |of| format!(" of {of}"));
        shown.then(|| format!("  {what} {table}: {rows}{of}"))
    };
    match progress {
        MoveProgress::Step(step) => Some((*step).to_owned()),
        MoveProgress::BackedUp(file) => Some(format!("Backup written: {}", file.display())),
        MoveProgress::Rows(TransferProgress::Checking { table, rows: n }) => {
            rows("checked", table, *n, None)
        }
        MoveProgress::Rows(TransferProgress::Copying { table, rows: n, of }) => {
            rows("copied", table, *n, Some(*of))
        }
        MoveProgress::Rows(TransferProgress::Verifying { table, rows: n, of }) => {
            rows("verified", table, *n, Some(*of))
        }
    }
}

async fn show<T>(
    console: &mut Console,
    mut heard: UnboundedReceiver<MoveProgress>,
    work: impl Future<Output = T>,
) -> T {
    use futures_util::future::{Either, select};
    let mut work = std::pin::pin!(work);
    let done = loop {
        let next = match select(work.as_mut(), std::pin::pin!(heard.recv())).await {
            Either::Left((done, _)) => break done,
            Either::Right((next, _)) => next,
        };
        match next {
            Some(progress) => line(&progress)
                .into_iter()
                .for_each(|text| console.line(text)),
            None => break work.await,
        }
    };
    while let Ok(progress) = heard.try_recv() {
        line(&progress)
            .into_iter()
            .for_each(|text| console.line(text));
    }
    done
}

/// Runs `work` with a stop flag that signals set, and prints how far it is.
pub(super) async fn watched<T>(
    console: &mut Console,
    work: impl AsyncFnOnce(&Control<'_>) -> Result<T, MoveError>,
) -> laravel::Result<T> {
    let stop = stop_on_signal(console)?;
    let (say, heard) = unbounded_channel();
    let tell = move |progress| {
        let _ = say.send(progress);
    };
    let control = Control { stop, tell: &tell };
    show(console, heard, work(&control)).await.map_err(failure)
}

pub(super) fn print(console: &mut Console, lines: Vec<String>) {
    lines.into_iter().for_each(|text| console.line(text));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum ZeroDates {
    /// Refuse the move.
    Refuse,
    /// Write NULL, where the column allows it.
    Null,
}

/// Move a tenant to another database engine. The old database is kept.
#[derive(clap::Parser)]
#[command(name = "tenant:convert")]
struct TenantConvert {
    /// The tenant id.
    id: String,
    /// The engine to move to: mysql, mariadb, pgsql or sqlite.
    #[arg(long, required_unless_present_any = ["status", "abort", "back"])]
    to: Option<ConnectionEngine>,
    /// Check everything, change nothing.
    #[arg(long, requires = "to")]
    dry_run: bool,
    /// Show the tenant's last move.
    #[arg(long, conflicts_with_all = ["to", "abort", "back"])]
    status: bool,
    /// Undo a move that has not switched, or stop one that runs; finish one that has switched.
    #[arg(long, conflicts_with_all = ["to", "back"])]
    abort: bool,
    /// Go back to the old database. Without `--confirm` it only says what would be lost.
    #[arg(long, conflicts_with = "to")]
    back: bool,
    /// Must repeat the tenant id for a move (`--to`) and for `--back`, which loses what was written
    /// since the move.
    #[arg(long, conflicts_with_all = ["status", "abort", "dry_run"])]
    confirm: Option<String>,
    /// Leave this table as the migrations make it. May be repeated.
    #[arg(long = "skip-table")]
    skip_tables: Vec<String>,
    /// What to do with MySQL's zero dates (`0000-00-00`).
    #[arg(long, value_enum, default_value = "refuse")]
    zero_dates: ZeroDates,
    /// Seconds running requests and jobs get to end after maintenance began. It must be longer
    /// than your web servers cache the maintenance state.
    #[arg(long, default_value_t = 35)]
    drain: u64,
}

#[laravel::console::command]
impl TenantConvert {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        crate::errorlog::about_tenant(&self.id);
        let id = tenant(&self.id)?;
        let options = MoveOptions {
            skip_tables: self.skip_tables,
            zero_dates_as_null: self.zero_dates == ZeroDates::Null,
            drain: Duration::from_secs(self.drain),
            ..MoveOptions::default()
        };
        if self.status {
            let found = moves::status(&id).await.map_err(failure)?;
            let lines = found.map_or_else(
                || vec![format!("Tenant {id} has not been moved or copied.")],
                |report| report.lines(),
            );
            print(console, lines);
            return Ok(());
        }
        if self.abort {
            let done = watched(console, async |c| moves::abort(&id, &options, c).await).await?;
            print(console, done.lines());
            return Ok(());
        }
        if self.back {
            match self.confirm.as_deref() {
                Some(confirm) if confirm == id.as_str() => {}
                Some(_) => {
                    return Err(laravel::Error::msg("--confirm must repeat the tenant id"));
                }
                None => {
                    let loss = moves::check_back(&id, &options).await.map_err(failure)?;
                    print(console, loss.lines());
                    return Err(laravel::Error::msg(format!(
                        "nothing was changed; pass --confirm={id} to go back"
                    )));
                }
            }
            let done = watched(console, async |c| moves::back(&id, &options, c).await).await?;
            print(console, done.lines());
            return Ok(());
        }
        let Some(to) = self.to else {
            return Err(laravel::Error::msg("--to is missing"));
        };
        if self.dry_run {
            let plan = watched(console, async |c| {
                moves::check_convert(&id, to, &options, c).await
            })
            .await?;
            print(console, plan.lines());
            console.line("Dry run: nothing was changed.");
            return Ok(());
        }
        if self.confirm.as_deref() != Some(id.as_str()) {
            return Err(laravel::Error::msg(format!(
                "nothing was changed: visitors get the maintenance page while the data moves; look \
                 at it first with --dry-run, then pass --confirm={id}"
            )));
        }
        let done = watched(console, async |c| {
            moves::convert(&id, to, &options, c).await
        })
        .await?;
        print(console, done.lines());
        Ok(())
    }
}

/// Remove the database that a finished tenant:convert kept. A backup of it is made first.
#[derive(clap::Parser)]
#[command(name = "tenant:discard-old")]
struct TenantDiscardOld {
    /// The tenant id.
    id: String,
    /// Must repeat the tenant id.
    #[arg(long)]
    confirm: Option<String>,
    /// Remove it although something wrote to it after the move. The backup has those rows.
    #[arg(long)]
    changed: bool,
}

#[laravel::console::command]
impl TenantDiscardOld {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        crate::errorlog::about_tenant(&self.id);
        let id = tenant(&self.id)?;
        if self.confirm.as_deref() != Some(id.as_str()) {
            return Err(laravel::Error::msg(format!(
                "refusing: this removes a database; pass --confirm={id}"
            )));
        }
        let options = MoveOptions {
            discard_changed: self.changed,
            ..MoveOptions::default()
        };
        let done = watched(console, async |c| {
            moves::discard_old(&id, &options, c).await
        })
        .await?;
        print(console, done.lines());
        Ok(())
    }
}

/// Registers `tenant:convert` and `tenant:discard-old`.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<TenantConvert>()
        .add::<TenantDiscardOld>();
}

#[cfg(test)]
mod tests {
    use laravel::testing::MakesConsoleRequests;

    use super::*;

    fn app() -> laravel::Application {
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(super::super::register)
            .create()
    }

    #[laravel::test]
    async fn nothing_is_removed_or_undone_without_the_tenants_id_repeated() {
        let app = app();
        for (command, needs) in [
            ("tenant:discard-old acme", "--confirm=acme"),
            ("tenant:discard-old acme --confirm=other", "--confirm=acme"),
            ("tenant:convert acme --to=pgsql", "--confirm=acme"),
            (
                "tenant:convert acme --back --confirm=other",
                "repeat the tenant id",
            ),
        ] {
            let done = app.command(command).await;
            done.assert_failed().assert_error_output_contains(needs);
        }
    }

    #[laravel::test]
    async fn a_move_needs_a_known_engine_and_one_action() {
        let app = app();
        for command in [
            "tenant:convert acme",
            "tenant:convert acme --to=oracle",
            "tenant:convert acme --to=pgsql --back",
            "tenant:convert acme --dry-run --abort",
            "tenant:convert acme --confirm=acme --abort",
            "tenant:copy acme",
            "tenant:copy acme acme2",
        ] {
            app.command(command).await.assert_failed();
        }
    }

    #[test]
    fn a_long_table_does_not_flood_the_console() {
        let copying = |rows| {
            line(&MoveProgress::Rows(TransferProgress::Copying {
                table: "t".into(),
                rows,
                of: 25_500,
            }))
        };
        let lines = (1..=25_500).filter_map(copying).count();
        assert_eq!(lines, 3);
    }
}
